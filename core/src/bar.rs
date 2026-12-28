//! La barre sous la conversation : le compte et ses quotas sur 5 h et 7 jours.
//!
//! Claude lance `bar render` après chaque réponse et lui passe un JSON sur l'entrée standard
//! (https://code.claude.com/docs/en/statusline). Les quotas y sont pour un abonnement Pro ou
//! Max, après la première réponse ; sinon on montre le dernier relevé de Baluchon, avec son
//! heure. Aucun appel réseau, aucune erreur affichée : une barre ne doit rien interrompre.

use crate::atomic::write_atomic;
use crate::env::now_s;
use crate::error::{CcpError, Result};
use crate::folder;
use crate::root::{Profile, ProfileDir, Root};
use crate::{cache, timefmt};
use clap::Subcommand;
use jiff::tz::TimeZone;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{BufReader, IsTerminal, Read};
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
fn live(input: Option<&Value>, now: i64) -> Vec<String> {
    let mut out = Vec::new();
    let Some(limits) = input.and_then(|v| v.get("rate_limits")) else {
        return out;
    };
    for (key, label) in [("five_hour", "5 h"), ("seven_day", "7 j")] {
        let Some(w) = limits.get(key) else { continue };
        let Some(pct) = w.get("used_percentage").and_then(Value::as_f64) else {
            continue;
        };
        let past = w
            .get("resets_at")
            .and_then(Value::as_i64)
            .is_some_and(|r| r <= now);
        if !past {
            out.push(format!("{label} {:.0} %", pct.clamp(0.0, 999.0)));
        }
    }
    out
}

/// Le dernier relevé de Baluchon, avec son heure.
fn cached(p: &ProfileDir, now: i64, tz: &TimeZone) -> Option<(Vec<String>, String)> {
    let u = cache::load(p)?.usage?;
    let mut out = Vec::new();
    for (bucket, label, window) in [
        (&u.five_hour, "5 h", FIVE_HOURS),
        (&u.seven_day, "7 j", SEVEN_DAYS),
    ] {
        let Some(b) = bucket else { continue };
        let past = match b.resets_at.as_deref().and_then(timefmt::parse_epoch) {
            Some(r) => r <= now,
            None => now - u.checked_at >= window,
        };
        if !past {
            out.push(format!("{label} {} %", b.pct));
        }
    }
    let when = timefmt::resume(u.checked_at, now, tz);
    // « 14:00 » le jour même, « jeu. 14:00 » sinon.
    let when = if when.contains(' ') {
        format!("relevé {when}")
    } else {
        format!("relevé à {when}")
    };
    (!out.is_empty()).then_some((out, when))
}

fn line(p: &ProfileDir, input: Option<&Value>) -> String {
    let now = now_s();
    let mut parts = vec![baluchon_texte::assainir(p.name.as_str(), 40).to_string()];
    let fresh = live(input, now);
    if !fresh.is_empty() {
        parts.extend(fresh);
        parts.join(" · ")
    } else if let Some((old, when)) = cached(p, now, &TimeZone::system()) {
        parts.extend(old);
        format!("{} ({when})", parts.join(" · "))
    } else {
        parts.join("")
    }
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

fn our_command(bar: Option<&Value>) -> Option<&str> {
    bar?.get("command")?
        .as_str()
        .filter(|c| c.contains("baluchon-core") && c.trim_end().ends_with(" bar render"))
}

enum Settings {
    /// Le booléen dit si le fichier existait.
    Read(Map<String, Value>, bool),
    /// Lien ou JSON illisible : on n'y touche pas.
    Unusable,
}

fn read_settings(p: &ProfileDir) -> Settings {
    let path = p.dir.join("settings.json");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::Read(Map::new(), false),
        Ok(m) if m.is_file() => match fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
        {
            Some(Value::Object(m)) => Settings::Read(m, true),
            _ => Settings::Unusable,
        },
        _ => Settings::Unusable,
    }
}

fn write_json(path: &Path, v: &Value) -> Result<()> {
    let mut s = serde_json::to_string_pretty(v)
        .map_err(|e| CcpError::Internal(format!("sérialisation des réglages : {e}")))?;
    s.push('\n');
    write_atomic(path, s.as_bytes())
        .map_err(|e| CcpError::Internal(format!("écriture des réglages impossible : {e}")))
}

fn ours(command: &str) -> Value {
    json!({ "type": "command", "command": command })
}

/// À chaque lancement : la clé USB change de lettre ou passe d'un Mac à un PC, et notre barre
/// doit désigner le noyau d'ici. Meilleur effort, jamais bloquant.
pub fn repair(root: &Root, p: &ProfileDir) {
    let Settings::Read(mut map, true) = read_settings(p) else {
        return;
    };
    let Ok(wanted) = command(root) else { return };
    if our_command(map.get("statusLine")).is_none_or(|c| c == wanted) {
        return;
    }
    if let Some(Value::Object(bar)) = map.get_mut("statusLine") {
        bar.insert("command".into(), wanted.into());
        let _ = write_json(&p.dir.join("settings.json"), &Value::Object(map));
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
        let Settings::Read(mut map, existed) = read_settings(&p) else {
            eprintln!("{name} : settings.json illisible ou lien, laissé tel quel.");
            continue;
        };
        let current = map.get("statusLine").cloned();
        let mine = our_command(current.as_ref()).is_some();
        if !mine {
            if current.is_some() && !replace {
                foreign.push(name);
                continue;
            }
            // L'ancienne est rangée et relue avant d'être remplacée.
            let keep = p.dir.join(BEFORE);
            let before = json!({ "statusLine": current, "fichier": existed });
            fs::create_dir_all(&p.dir)
                .map_err(|e| CcpError::Internal(format!("dossier du compte : {e}")))?;
            write_json(&keep, &before)?;
            let back = fs::read(&keep)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
            if back.as_ref() != Some(&before) {
                return Err(CcpError::Internal(format!(
                    "{name} : ancienne barre non relue, rien n'est remplacé"
                )));
            }
        }
        map.insert("statusLine".into(), ours(&wanted));
        write_json(&p.dir.join("settings.json"), &Value::Object(map))?;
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
        let Settings::Read(mut map, existed) = read_settings(&p) else {
            eprintln!("{name} : settings.json illisible ou lien, laissé tel quel.");
            continue;
        };
        if !existed || our_command(map.get("statusLine")).is_none() {
            eprintln!("{name} : la barre Baluchon n'est pas en place.");
            continue;
        }
        let keep = p.dir.join(BEFORE);
        let before = fs::read(&keep)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        match before.as_ref().and_then(|v| v.get("statusLine")) {
            Some(old) if !old.is_null() => {
                map.insert("statusLine".into(), old.clone());
            }
            _ => {
                map.remove("statusLine");
            }
        }
        let path = p.dir.join("settings.json");
        let created_by_us = before.as_ref().and_then(|v| v.get("fichier")) == Some(&false.into());
        if map.is_empty() && created_by_us {
            fs::remove_file(&path)
                .map_err(|e| CcpError::Internal(format!("{name} : retrait impossible : {e}")))?;
        } else {
            write_json(&path, &Value::Object(map))?;
        }
        let _ = fs::remove_file(&keep);
        eprintln!("{name} : barre retirée.");
    }
    Ok(0)
}

fn state(root: &Root) -> Result<i32> {
    let mut s = String::new();
    for p in targets(root, None)? {
        let what = match read_settings(&p) {
            Settings::Unusable => "settings.json illisible",
            Settings::Read(map, _) => match map.get("statusLine") {
                None => "pas de barre",
                v if our_command(v).is_some() => "barre Baluchon",
                Some(_) => "une autre barre",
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
