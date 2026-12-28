//! La barre sous la conversation : le compte et ses quotas sur 5 h et 7 jours.
//!
//! Claude lance `bar render` après chaque réponse et lui passe un JSON sur l'entrée standard
//! (https://code.claude.com/docs/en/statusline). Les quotas y sont pour un abonnement Pro ou
//! Max, après la première réponse ; sinon on montre le dernier relevé de Baluchon, avec son
//! heure. Aucun appel réseau, aucune erreur affichée : une barre ne doit rien interrompre.

use crate::atomic::write_checked;
use crate::env::now_s;
use crate::error::{CcpError, Result};
use crate::folder;
use crate::lock::{self, Acquire};
use crate::root::{Profile, ProfileDir, Root};
use crate::{cache, timefmt};
use clap::Subcommand;
use jiff::tz::TimeZone;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{self, BufReader, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// La barre que la personne avait, à rendre au retrait.
const BEFORE: &str = ".baluchon-barre-avant.json";
/// Claude ferme l'entrée aussitôt écrite ; au-delà on affiche sans elle (50 ms en tout).
const INPUT_WAIT: Duration = Duration::from_millis(30);
const FIVE_HOURS: i64 = 5 * 3600;
const SEVEN_DAYS: i64 = 7 * 86400;

#[derive(Subcommand, Debug)]
pub enum BarCmd {
    /// La ligne à afficher (lancée par Claude).
    Render,
    /// Pose la barre sur un compte, ou sur tous.
    On {
        account: Option<String>,
        /// La personne accepte de remplacer la barre qu'elle avait.
        #[arg(long)]
        replace: bool,
    },
    /// Retire la barre et remet ce qu'il y avait avant.
    Off { account: Option<String> },
    /// Dit, compte par compte, quelle barre est en place.
    Show,
}

// --------------------------------------------------------------------- affichage

/// Le premier objet JSON de l'entrée, sans attendre sa fermeture.
fn read_input() -> Option<Value> {
    if std::io::stdin().is_terminal() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let input = BufReader::new(std::io::stdin().lock().take(1 << 20));
        let first = serde_json::Deserializer::from_reader(input)
            .into_iter::<Value>()
            .next();
        let _ = tx.send(first.and_then(|v| v.ok()));
    });
    rx.recv_timeout(INPUT_WAIT).ok().flatten()
}

/// Le compte de cette conversation : d'après le dossier de réglages que Claude a reçu, sinon
/// d'après l'endroit où il range la conversation.
fn current_account(root: &Root, input: Option<&Value>) -> Option<ProfileDir> {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            let t = Path::new(input?.get("transcript_path")?.as_str()?);
            t.ancestors()
                .find(|a| a.file_name().is_some_and(|n| n == "projects"))?
                .parent()
                .map(Path::to_path_buf)
        })?;
    let name = config.file_name()?.to_str()?;
    let p = root.profile(&Profile::parse(name).ok()?);
    let same = fs::canonicalize(&config).ok()? == fs::canonicalize(&p.dir).ok()?;
    same.then_some(p)
}

/// Les quotas que Claude vient de donner. Une fenêtre déjà remise à zéro ne dit plus rien.
fn live(input: Option<&Value>, key: &str, now: i64) -> Option<String> {
    let w = input?.get("rate_limits")?.get(key)?;
    if w.get("resets_at")
        .and_then(Value::as_i64)
        .is_some_and(|r| r <= now)
    {
        return None;
    }
    let pct = w.get("used_percentage")?.as_f64()?;
    Some(format!("{:.0} %", pct.clamp(0.0, 999.0)))
}

fn line(p: &ProfileDir, input: Option<&Value>) -> String {
    let now = now_s();
    let mut parts = vec![baluchon_texte::assainir(p.name.as_str(), 40)];
    let cached = std::cell::OnceCell::new();
    for (key, label, window) in [
        ("five_hour", "5 h", FIVE_HOURS),
        ("seven_day", "7 j", SEVEN_DAYS),
    ] {
        if let Some(pct) = live(input, key, now) {
            parts.push(format!("{label} {pct}"));
            continue;
        }
        let Some(u) = cached.get_or_init(|| cache::load(p)?.usage) else {
            continue;
        };
        let bucket = if key == "five_hour" {
            &u.five_hour
        } else {
            &u.seven_day
        };
        let Some(b) = bucket else { continue };
        let past = b
            .resets_at
            .as_deref()
            .and_then(timefmt::parse_epoch)
            .map_or_else(|| now.saturating_sub(u.checked_at) >= window, |r| r <= now);
        if !past {
            let when = timefmt::resume(u.checked_at, now, &TimeZone::system());
            let at = if when.contains(' ') { "" } else { "à " };
            parts.push(format!("{label} {} % (relevé {at}{when})", b.pct));
        }
    }
    parts.join(" · ")
}

/// Toujours en succès, et muet quand on ne sait pas quoi dire.
pub fn render(root: &Root) -> Result<i32> {
    let input = read_input();
    if let Some(p) = current_account(root, input.as_ref()) {
        let _ = crate::cli::out(&format!("{}\n", line(&p, input.as_ref())));
    }
    Ok(0)
}

// ----------------------------------------------------------------------- réglage

/// Entre apostrophes pour sh et Git Bash : espaces, accents et `$` passent tels quels.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn shell_path(s: &str) -> String {
    let s = folder::plain_path(s);
    if cfg!(windows) {
        s.replace('\\', "/")
    } else {
        s
    }
}

/// Le noyau lui-même, sans bash : la même forme sous Windows.
fn command(root: &Root) -> Result<String> {
    let exe = std::env::current_exe()
        .map_err(|e| CcpError::Internal(format!("exécutable courant illisible : {e}")))?;
    Ok(format!(
        "{} --root {} bar render",
        quote(&shell_path(&exe.to_string_lossy())),
        quote(&shell_path(root.as_str()))
    ))
}

fn ours(command: &str) -> Value {
    json!({ "type": "command", "command": command })
}

/// La forme exacte de la commande que Baluchon écrit, quel que soit son emplacement.
fn generated(c: &str) -> bool {
    let Some((exe, root)) = c
        .strip_suffix(" bar render")
        .and_then(|v| v.split_once(" --root "))
    else {
        return false;
    };
    let unquote = |s: &str| {
        let raw = s
            .strip_prefix('\'')?
            .strip_suffix('\'')?
            .replace(r"'\''", "'");
        (quote(&raw) == s && !raw.is_empty()).then_some(raw)
    };
    unquote(exe).is_some_and(|e| {
        matches!(
            e.rsplit('/').next(),
            Some("baluchon-core" | "baluchon-core.exe")
        )
    }) && unquote(root).is_some()
}

struct Document {
    path: PathBuf,
    bytes: Option<Vec<u8>>,
    map: Map<String, Value>,
}

impl Document {
    fn read(p: &ProfileDir, name: &str) -> Result<Self> {
        let path = p.dir.join(name);
        let invalid = || {
            CcpError::Internal(format!(
                "{} : {name} illisible, rien n'est remplacé",
                p.name
            ))
        };
        let bytes = read_optional(&path).map_err(|_| invalid())?;
        let map = match &bytes {
            None => Map::new(),
            Some(b) => serde_json::from_slice::<Map<String, Value>>(b).map_err(|_| invalid())?,
        };
        Ok(Self { path, bytes, map })
    }

    fn unchanged(&self) -> std::io::Result<()> {
        if read_optional(&self.path).map_err(std::io::Error::other)? != self.bytes {
            return Err(std::io::Error::other("les réglages ont changé, recommence"));
        }
        Ok(())
    }

    fn save(&mut self, other: &Self) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(&self.map).map_err(std::io::Error::other)?;
        bytes.push(b'\n');
        write_checked(&self.path, &bytes, || {
            other.unchanged()?;
            self.unchanged()
        })?;
        self.bytes = Some(bytes);
        self.unchanged()?;
        Ok(())
    }

    fn before(p: &ProfileDir) -> Result<Self> {
        let doc = Self::read(p, BEFORE)?;
        if doc.bytes.is_some()
            && (!doc.map.contains_key("statusLine")
                || !doc.map.get("fichier").is_some_and(Value::is_boolean)
                || doc.map.get("commande").is_some_and(|v| !v.is_string()))
        {
            return Err(CcpError::Internal(format!(
                "{} : sauvegarde de la barre invalide, rien n'est remplacé",
                p.name
            )));
        }
        Ok(doc)
    }

    /// Copie le fichier sous un nom libre et repart d'un contenu vide.
    fn set_aside(&mut self) -> Result<()> {
        let bytes = self.bytes.as_deref().unwrap_or_default();
        for n in 1..100 {
            let aside = self.path.with_extension(format!("{n}.json"));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&aside)
            {
                Ok(mut f) => {
                    f.write_all(bytes)?;
                    f.sync_all()?;
                    self.map.clear();
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(CcpError::Internal(format!(
            "trop d'anciennes sauvegardes de barre à côté de {}",
            self.path.display()
        )))
    }

    fn installed(&self, before: &Self) -> bool {
        let Some(current) = self.map.get("statusLine") else {
            return false;
        };
        let Some(c) = current.get("command").and_then(Value::as_str) else {
            return false;
        };
        if *current != ours(c) || before.bytes.is_none() {
            return false;
        }
        if let Some(written) = before.map.get("commande") {
            return written == c || before.map.get("transition").and_then(Value::as_str) == Some(c);
        }
        // Ancienne sauvegarde sans commande : exiger la forme exacte produite
        // par quote, y compris les apostrophes échappées des chemins.
        generated(c)
    }

    fn activate(&mut self, before: &mut Self, wanted: &str) -> Result<()> {
        if self.installed(before) {
            if self.map.get("statusLine") == Some(&ours(wanted)) {
                return Ok(());
            }
            // L'ancien et le nouveau chemin restent reconnaissables en cas
            // d'arrêt entre l'écriture de la sauvegarde et celle des réglages.
            before.map.insert(
                "transition".into(),
                self.map["statusLine"]["command"].clone(),
            );
        } else {
            if before.bytes.is_some()
                && before.map.get("statusLine")
                    != Some(self.map.get("statusLine").unwrap_or(&Value::Null))
            {
                // La personne a changé sa barre à la main depuis : c'est celle-là qu'il faudra
                // rendre. L'ancienne sauvegarde est mise de côté, jamais écrasée.
                before.set_aside()?;
            }
            before.map.insert(
                "statusLine".into(),
                self.map.get("statusLine").cloned().unwrap_or(Value::Null),
            );
            before
                .map
                .insert("fichier".into(), Value::Bool(self.bytes.is_some()));
            before.map.insert(
                "presente".into(),
                Value::Bool(self.map.contains_key("statusLine")),
            );
        }
        before.map.insert("commande".into(), wanted.into());
        before.save(self)?;
        self.map.insert("statusLine".into(), ours(wanted));
        self.save(before)?;
        if before.map.remove("transition").is_some() {
            before.save(self)?;
        }
        Ok(())
    }
}

pub fn repair(root: &Root, p: &ProfileDir) {
    if let Ok(_guard) = edit_guard(p) {
        repair_locked(root, p);
    }
}

pub(crate) fn repair_locked(root: &Root, p: &ProfileDir) {
    let Ok(mut settings) = Document::read(p, "settings.json") else {
        return;
    };
    if !settings.map.contains_key("statusLine") {
        return;
    }
    let Ok(mut before) = Document::before(p) else {
        return;
    };
    if settings.installed(&before) {
        if let Ok(wanted) = command(root) {
            let _ = settings.activate(&mut before, &wanted);
        }
    }
}

/// Les comptes visés : celui nommé, sinon tous.
fn targets(root: &Root, account: Option<&str>) -> Result<Vec<ProfileDir>> {
    let all = folder::accounts(root);
    if all.is_empty() {
        return Err(CcpError::Usage("aucun compte dans Baluchon".into()));
    }
    let names = match account {
        Some(a) if all.iter().any(|x| x == a) => vec![a.to_string()],
        Some(_) => {
            return Err(CcpError::Usage(format!(
                "compte inconnu. Comptes disponibles : {}",
                all.join(", ")
            )))
        }
        None => all,
    };
    names
        .iter()
        .map(|n| Ok(root.profile(&Profile::parse(n)?)))
        .collect()
}

fn on(root: &Root, account: Option<&str>, replace: bool) -> Result<i32> {
    let wanted = command(root)?;
    let mut foreign = Vec::new();
    for p in targets(root, account)? {
        let name = p.name.as_str().to_string();
        let _guard = edit_guard(&p)?;
        let mut settings = Document::read(&p, "settings.json")?;
        let mut before = Document::before(&p)?;
        if settings.map.contains_key("statusLine") && !settings.installed(&before) && !replace {
            foreign.push(name);
            continue;
        }
        settings.activate(&mut before, &wanted)?;
        eprintln!("{name} : barre activée.");
    }
    if foreign.is_empty() {
        crate::cli::out("action\tfait\n")?;
    } else {
        eprintln!("Une barre est déjà choisie pour : {}.", foreign.join(", "));
        crate::cli::out("action\tdemander\n")?;
    }
    Ok(0)
}

fn off(root: &Root, account: Option<&str>) -> Result<i32> {
    for p in targets(root, account)? {
        let name = p.name.as_str().to_string();
        let _guard = edit_guard(&p)?;
        let mut settings = Document::read(&p, "settings.json")?;
        let before = Document::before(&p)?;
        if !settings.installed(&before) {
            eprintln!("{name} : la barre Baluchon n'est pas en place ou sa sauvegarde est absente. Rien n'est retiré.");
            continue;
        }
        let old = &before.map["statusLine"];
        if !old.is_null() || before.map.get("presente") == Some(&Value::Bool(true)) {
            settings.map.insert("statusLine".into(), old.clone());
        } else {
            settings.map.remove("statusLine");
        }
        if settings.map.is_empty() && before.map["fichier"] == false {
            before.unchanged()?;
            settings.unchanged()?;
            fs::remove_file(&settings.path)?;
            settings.bytes = None;
        } else {
            settings.save(&before)?;
        }
        settings.unchanged()?;
        before.unchanged()?;
        fs::remove_file(&before.path)?;
        eprintln!("{name} : barre retirée.");
    }
    Ok(0)
}

fn state(root: &Root) -> Result<i32> {
    let mut s = String::new();
    for p in targets(root, None)? {
        let what = match Document::read(&p, "settings.json") {
            Err(_) => "settings.json illisible",
            Ok(doc) if !doc.map.contains_key("statusLine") => "pas de barre",
            Ok(doc) => match Document::before(&p) {
                Err(_) => "sauvegarde de la barre illisible",
                Ok(before) if doc.installed(&before) => "barre Baluchon",
                _ => "une autre barre",
            },
        };
        s.push_str(&format!("{}\t{what}\n", p.name.as_str()));
    }
    crate::cli::out(&s)?;
    Ok(0)
}

pub fn run(root: &Root, cmd: BarCmd) -> Result<i32> {
    match cmd {
        BarCmd::Render => render(root),
        BarCmd::On { account, replace } => on(root, account.as_deref(), replace),
        BarCmd::Off { account } => off(root, account.as_deref()),
        BarCmd::Show => state(root),
    }
}

/// Ne jamais confondre une erreur de lecture et un fichier absent.
fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(fs::read(path)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(_) => Err(CcpError::Internal(
            "fichier attendu, lien ou dossier trouvé".into(),
        )),
        Err(e) => Err(e.into()),
    }
}

fn edit_guard(p: &ProfileDir) -> Result<lock::SessionGuard> {
    match lock::try_acquire(p) {
        Acquire::Got(g) => Ok(g),
        Acquire::Busy => Err(CcpError::SessionBusy(format!(
            "« {} » est occupé, ferme ses fenêtres puis recommence",
            p.name
        ))),
        Acquire::Unsupported(why) => Err(CcpError::Internal(format!("{why} : écriture refusée"))),
    }
}
