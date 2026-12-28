//! `conversations` et `resume` : retrouver ses conversations, tous comptes confondus, et en
//! reprendre une, au besoin en la COPIANT dans un autre compte.
//!
//! Claude range chaque conversation dans `<config>/projects/<dossier>/<id>.jsonl`, avec à côté
//! `<id>/` (sous-agents, gros résultats). `<dossier>` est le chemin du projet où tout ce qui n'est
//! pas une lettre ou un chiffre ASCII devient `-` ; au-delà de 200 caractères il est tronqué et
//! suivi d'une empreinte (code.claude.com/docs/en/sessions). Le format des lignes est interne à
//! Claude et change selon les versions : on n'en lit que le minimum, et un fichier qu'on ne
//! comprend pas est ignoré et compté, jamais une panne.
//!
//! Lecture BORNÉE : le début (titre, dossier) et la fin (date), jamais le fichier entier.
//!
//! Le compte de l'ordinateur (`~/.claude`) est une SOURCE seulement : ce module n'y écrit jamais.
//! Le script ne le demande (`--machine`) que sur un ordinateur marqué comme étant à la personne.

use crate::cli::out;
use crate::env::Env;
use crate::error::{CcpError, Result};
use crate::ext::Extension;
use crate::folder::{self, identity, plain_path};
use crate::lock;
use crate::root::{Profile, Root};
use baluchon_texte::assainir;
use clap::Args;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde::Serialize;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use unicode_normalization::UnicodeNormalization;

#[derive(Args, Debug)]
pub struct ListArgs {
    /// Tous les dossiers, pas seulement le dossier courant.
    #[arg(long)]
    pub all: bool,
    #[arg(long, conflicts_with = "menu")]
    pub json: bool,
    /// Pour le menu : les dix dernières, `id<TAB>libellé`.
    #[arg(long)]
    pub menu: bool,
    /// Montrer aussi les conversations de l'ordinateur (poste de la personne seulement).
    #[arg(long)]
    pub machine: bool,
    /// Combien de conversations montrer, les plus récentes d'abord.
    #[arg(long, value_name = "N", default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: u32,
}

#[derive(Args, Debug)]
pub struct ResumeArgs {
    /// Identifiant (ou son début) ; sans lui, la plus récente du dossier courant.
    pub id: Option<String>,
    /// Compte qui doit la reprendre.
    #[arg(long, value_name = "COMPTE")]
    pub with: Option<String>,
    /// Accord donné d'avance pour copier (jamais pour perdre des échanges).
    #[arg(long)]
    pub yes: bool,
    /// Accord donné à la question posée : `copier`, `remplacer` ou `remplacer-perte`.
    #[arg(long, value_name = "CODE")]
    pub accord: Option<String>,
    #[arg(long)]
    pub machine: bool,
}

const LOCAL_LABEL: &str = "cet ordinateur";
/// Ce qu'on lit au plus au début d'un fichier pour trouver le premier message.
const HEAD_MAX: u64 = 2 * 1024 * 1024;
const HEAD_LINES: usize = 500;
/// Ce qu'on lit à la fin pour dater le dernier message.
const TAIL_MAX: u64 = 128 * 1024;
const TAIL_WIDE: u64 = 8 * 1024 * 1024;
const SLUG_MAX: usize = 200;
const TITLE_MAX: usize = 80;

// ------------------------------------------------------------------ inventaire

/// Un dossier `projects` à lire. `account: None` = le compte de l'ordinateur.
struct Source {
    account: Option<String>,
    projects: PathBuf,
}

fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

fn sources(env: &Env, root: &Root, machine: bool) -> Vec<Source> {
    let mut v = Vec::new();
    for name in folder::accounts(root) {
        let Ok(p) = Profile::parse(&name) else {
            continue;
        };
        let projects = root.profile(&p).dir.join("projects");
        // Un lien n'est jamais suivi : chez un invité, il pourrait mener aux conversations de
        // l'ordinateur.
        if is_real_dir(&projects) {
            v.push(Source {
                account: Some(name),
                projects,
            });
        }
    }
    if machine {
        v.push(Source {
            account: None,
            projects: env.home.join(".claude").join("projects"),
        });
    }
    v
}

/// Le nom de dossier que Claude donne à un chemin : une unité UTF-16 hors `[a-zA-Z0-9]` = un `-`.
fn slug(path: &str) -> String {
    path.encode_utf16()
        .map(|u| match u8::try_from(u) {
            Ok(b) if b.is_ascii_alphanumeric() => b as char,
            _ => '-',
        })
        .collect()
}

/// macOS et Windows ignorent la casse des noms ; le dossier exact est revérifié ensuite par son
/// identité, avec le `cwd` écrit dans le fichier.
fn fold(s: &str) -> String {
    if cfg!(any(target_os = "macos", windows)) {
        s.to_ascii_lowercase()
    } else {
        s.to_string()
    }
}

/// Les noms sous lesquels Claude a pu ranger les conversations de `dir`.
fn slugs_of(dir: &Path) -> Vec<String> {
    let mut paths = vec![dir.to_path_buf()];
    if let Ok(c) = fs::canonicalize(dir) {
        paths.push(c);
    }
    let mut v = Vec::new();
    for p in paths {
        let text = plain_path(&p.to_string_lossy());
        // Un accent peut être composé ou non selon qui a créé le dossier.
        for form in [
            text.clone(),
            text.nfc().collect::<String>(),
            text.nfd().collect::<String>(),
        ] {
            let s = fold(&slug(&form));
            if !v.contains(&s) {
                v.push(s);
            }
        }
    }
    v
}

fn dir_matches(name: &str, slugs: &[String]) -> bool {
    let name = fold(name);
    slugs.iter().any(|s| {
        if s.len() <= SLUG_MAX {
            name == *s
        } else {
            // Chemin long : 200 caractères puis une empreinte qu'on ne recalcule pas.
            name.starts_with(&format!("{}-", &s[..SLUG_MAX]))
        }
    })
}

/// Un fichier de conversation, pas encore lu.
struct Entry {
    account: Option<String>,
    id: String,
    project: String,
    dir: PathBuf,
    file: PathBuf,
    size: u64,
    modified: SystemTime,
}

/// L'identifiant sert d'argument à Claude et de nom de fichier : charset strict, pas d'option
/// déguisée. `agent-…` = transcription d'un sous-agent, pas une conversation.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && !id.starts_with('-')
        && !id.starts_with("agent-")
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn entries(
    sources: &[Source],
    mut dir_ok: impl FnMut(&str) -> bool,
    mut id_ok: impl FnMut(&str) -> bool,
) -> Vec<Entry> {
    let mut v = Vec::new();
    for s in sources {
        for d in fs::read_dir(&s.projects).into_iter().flatten().flatten() {
            let project = d.file_name().to_string_lossy().into_owned();
            if !d.file_type().is_ok_and(|t| t.is_dir()) || !dir_ok(&project) {
                continue;
            }
            for f in fs::read_dir(d.path()).into_iter().flatten().flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                let Some(id) = name.strip_suffix(".jsonl") else {
                    continue;
                };
                // `file_type` ne suit pas les liens : un lien n'est jamais lu.
                if !f.file_type().is_ok_and(|t| t.is_file()) || !valid_id(id) || !id_ok(id) {
                    continue;
                }
                let meta = f.metadata().ok();
                v.push(Entry {
                    account: s.account.clone(),
                    id: id.to_string(),
                    project: project.clone(),
                    dir: d.path(),
                    file: f.path(),
                    size: meta.as_ref().map_or(0, fs::Metadata::len),
                    modified: meta
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(SystemTime::UNIX_EPOCH),
                });
            }
        }
    }
    v
}

// ------------------------------------------------------------------ lecture

struct Conv {
    entry: Entry,
    cwd: Option<String>,
    title: String,
    /// Date du dernier message (millisecondes) : une copie garde la date de l'échange, pas celle
    /// de la copie.
    stamp: i64,
}

enum Read1 {
    Conv(Box<Conv>),
    /// Illisible ou tronqué.
    Broken,
    /// Lisible, mais aucun message : rien à reprendre.
    Empty,
}

/// Le texte tapé par la personne, s'il y en a un dans cette ligne.
fn prompt_text(v: &serde_json::Value) -> Option<String> {
    let flag = |k: &str| v.get(k).and_then(serde_json::Value::as_bool) == Some(true);
    if v.get("type")?.as_str()? != "user"
        || flag("isMeta")
        || flag("isSidechain")
        || flag("isCompactSummary")
    {
        return None;
    }
    // Ce que Claude ajoute lui-même au nom de la personne.
    const NOISE: &[&str] = &[
        "<command-",
        "<local-command",
        "<system-reminder",
        "<ide_",
        "<bash-",
        "<task-notification",
        "Caveat:",
        "[Request interrupted",
    ];
    let typed = |s: &str| {
        let s = s.trim_start();
        !s.is_empty() && !NOISE.iter().any(|n| s.starts_with(n))
    };
    match v.get("message")?.get("content")? {
        serde_json::Value::String(s) => typed(s).then(|| s.clone()),
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .find(|s| typed(s))
            .map(str::to_string),
        _ => None,
    }
}

fn stamp_of(v: &serde_json::Value) -> Option<i64> {
    let t: Timestamp = v.get("timestamp")?.as_str()?.parse().ok()?;
    Some(t.as_millisecond())
}

/// La fin du fichier : `Err` si la dernière ligne est coupée, sinon la date du dernier message.
fn tail_stamp(
    f: &mut File,
    size: u64,
    window: u64,
) -> io::Result<std::result::Result<Option<i64>, ()>> {
    let from = size.saturating_sub(window);
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::new();
    f.take(window).read_to_end(&mut buf)?;
    let complete = buf.ends_with(b"\n");
    let mut lines: Vec<&[u8]> = buf
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .collect();
    // Le premier morceau commence au milieu d'une ligne.
    if from > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    if !complete {
        let whole = lines
            .last()
            .is_some_and(|l| serde_json::from_slice::<serde_json::Value>(l).is_ok());
        if !whole {
            return Ok(Err(()));
        }
    }
    Ok(Ok(lines.iter().rev().find_map(|l| {
        serde_json::from_slice(l).ok().as_ref().and_then(stamp_of)
    })))
}

fn inspect(entry: Entry) -> Read1 {
    if entry.size == 0 {
        return Read1::Empty;
    }
    let Ok(mut f) = File::open(&entry.file) else {
        return Read1::Broken;
    };
    let mut tail = tail_stamp(&mut f, entry.size, TAIL_MAX);
    // Un dernier message plus long que la fenêtre (image, gros résultat d'outil) : on élargit une
    // fois, sinon la conversation serait datée du fichier et non de l'échange.
    if !matches!(tail, Ok(Ok(Some(_)))) && entry.size > TAIL_MAX {
        tail = tail_stamp(&mut f, entry.size, TAIL_WIDE);
    }
    let tail = match tail {
        Ok(Ok(t)) => t,
        _ => return Read1::Broken,
    };
    if f.seek(SeekFrom::Start(0)).is_err() {
        return Read1::Broken;
    }
    let mut reader = BufReader::new(f.take(HEAD_MAX));
    let (mut cwd, mut fallback_cwd, mut title) = (None, None, None);
    let (mut parsed, mut messages, mut cut, mut read) = (0, 0, false, 0u64);
    let mut line = Vec::new();
    for _ in 0..HEAD_LINES {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(n) => read += n as u64,
            Err(_) => return Read1::Broken,
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&line) else {
            // Coupée par NOTRE borne (image collée dans le premier message) : pas un défaut.
            cut |= read >= HEAD_MAX;
            continue;
        };
        parsed += 1;
        if matches!(
            v.get("type").and_then(|t| t.as_str()),
            Some("user" | "assistant")
        ) {
            messages += 1;
        }
        if cwd.is_none() {
            if let Some(c) = v.get("cwd").and_then(|c| c.as_str()) {
                // Le dossier de la conversation est celui qui porte le nom du rangement ; un
                // `cd` en cours de route n'est pas lui.
                if dir_matches(&entry.project, &slugs_of(Path::new(c))) {
                    cwd = Some(c.to_string());
                } else if fallback_cwd.is_none() {
                    fallback_cwd = Some(c.to_string());
                }
            }
        }
        if title.is_none() {
            title = prompt_text(&v);
        }
        if title.is_some() && cwd.is_some() {
            break;
        }
    }
    if parsed == 0 && !cut {
        return Read1::Broken;
    }
    if messages == 0 && !cut {
        return Read1::Empty;
    }
    let title = match title {
        Some(t) => assainir(&t, TITLE_MAX),
        None if cut => "(premier message très long)".to_string(),
        None => "(sans texte)".to_string(),
    };
    let stamp = tail.unwrap_or_else(|| {
        entry
            .modified
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64)
    });
    Read1::Conv(Box::new(Conv {
        cwd: cwd.or(fallback_cwd),
        entry,
        title,
        stamp,
    }))
}

struct Found {
    /// Les plus récentes d'abord.
    convs: Vec<Conv>,
    /// Fichiers ouverts, illisibles ou tronqués.
    ignored: usize,
    /// Fichiers laissés fermés, plus anciens.
    rest: usize,
}

/// Les `max` conversations les plus récentes d'après la date du FICHIER. On n'ouvre que
/// celles-là : une vraie machine en compte des milliers, et tout lire prend des minutes.
fn newest(mut list: Vec<Entry>, max: usize, mut keep: impl FnMut(&Conv) -> bool) -> Found {
    list.sort_by_key(|e| std::cmp::Reverse(e.modified));
    let (mut convs, mut ignored) = (Vec::new(), 0);
    let mut list = list.into_iter();
    while convs.len() < max {
        let Some(e) = list.next() else { break };
        match inspect(e) {
            Read1::Conv(c) if keep(&c) => convs.push(*c),
            Read1::Broken => ignored += 1,
            _ => {}
        }
    }
    sort(&mut convs);
    Found {
        convs,
        ignored,
        rest: list.len(),
    }
}

fn sort(v: &mut [Conv]) {
    v.sort_by(|a, b| {
        b.stamp
            .cmp(&a.stamp)
            // À date égale (original et copie) : Baluchon avant l'ordinateur, puis le fichier
            // touché en dernier.
            .then_with(|| a.entry.account.is_none().cmp(&b.entry.account.is_none()))
            .then_with(|| b.entry.modified.cmp(&a.entry.modified))
    });
}

/// Les conversations du dossier `here`.
fn of_folder(sources: &[Source], here: &Path, max: usize) -> Found {
    let slugs = slugs_of(here);
    let id = identity(here);
    let list = entries(sources, |d| dir_matches(d, &slugs), |_| true);
    // Deux chemins différents peuvent donner le même nom (`a/b-c` et `a/b/c`).
    newest(list, max, |c| {
        match c.cwd.as_deref().map(Path::new).and_then(identity) {
            Some(other) => Some(other) == id,
            None => true,
        }
    })
}

// ------------------------------------------------------------------ affichage

fn account_label(a: &Option<String>) -> &str {
    a.as_deref().unwrap_or(LOCAL_LABEL)
}

fn when(stamp: i64) -> String {
    Timestamp::from_millisecond(stamp).map_or_else(
        |_| "date inconnue".to_string(),
        |t| {
            t.to_zoned(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}

fn human(size: u64) -> String {
    match size {
        0..=1023 => format!("{size} o"),
        1024..=1_048_575 => format!("{} Ko", size / 1024),
        _ => format!("{:.1} Mo", size as f64 / 1_048_576.0),
    }
}

fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

#[derive(Serialize)]
struct Item<'a> {
    id: &'a str,
    account: Option<&'a str>,
    computer: bool,
    folder: Option<&'a str>,
    date: String,
    size: u64,
    title: &'a str,
}

pub fn list(env: &Env, root: &Root, args: &ListArgs) -> Result<i32> {
    let sources = sources(env, root, args.machine);
    if args.menu {
        return menu(&sources);
    }
    let max = args.limit as usize;
    let Found {
        convs,
        ignored,
        rest,
    } = if args.all {
        newest(entries(&sources, |_| true, |_| true), max, |_| true)
    } else {
        of_folder(&sources, &folder::current_dir()?, max)
    };
    if args.json {
        let items: Vec<Item> = convs
            .iter()
            .map(|c| Item {
                id: &c.entry.id,
                account: c.entry.account.as_deref(),
                computer: c.entry.account.is_none(),
                folder: c.cwd.as_deref(),
                date: Timestamp::from_millisecond(c.stamp)
                    .map(|t| t.to_string())
                    .unwrap_or_default(),
                size: c.entry.size,
                title: &c.title,
            })
            .collect();
        let s = serde_json::to_string(&serde_json::json!({
            "schema": 1,
            "ignored": ignored,
            // Celles d'ici plus les fichiers laissés fermés par --limit.
            "total": items.len() + rest,
            "conversations": items,
        }))
        .map_err(|e| CcpError::Internal(format!("sérialisation JSON : {e}")))?;
        out(&format!("{s}\n"))?;
        return Ok(0);
    }
    let mut s = String::new();
    if convs.is_empty() {
        s.push_str(if args.all {
            "Aucune conversation.\n"
        } else {
            "Aucune conversation dans ce dossier. « baluchon conversations --tout » les montre toutes.\n"
        });
    } else {
        let width = convs
            .iter()
            .map(|c| account_label(&c.entry.account).chars().count())
            .max()
            .unwrap_or(6)
            .clamp(6, 24);
        s.push_str(&format!(
            "{:<16}  {:<width$}  {:>8}  {:<8}  DÉBUT\n",
            "DATE", "COMPTE", "TAILLE", "ID"
        ));
        for c in &convs {
            s.push_str(&format!(
                "{:<16}  {:<width$}  {:>8}  {:<8}  {}\n",
                when(c.stamp),
                account_label(&c.entry.account),
                human(c.entry.size),
                short(&c.entry.id),
                c.title
            ));
            if args.all {
                if let Some(d) = &c.cwd {
                    s.push_str(&format!("{:18}dans {}\n", "", assainir(d, 200)));
                }
            }
        }
        s.push_str("\nPour reprendre : baluchon reprendre <ID>\n");
    }
    if rest > 0 {
        s.push_str(&format!("Et {rest} autres : --limite N en montre plus.\n"));
    }
    if ignored > 0 {
        s.push_str(&format!(
            "Fichiers illisibles ou tronqués, ignorés : {ignored}\n"
        ));
    }
    out(&s)?;
    Ok(0)
}

/// Les dix dernières conversations, tous dossiers. On s'arrête à la dixième différente.
fn menu(sources: &[Source]) -> Result<i32> {
    let mut ids = HashSet::new();
    let mut list = entries(sources, |_| true, |_| true);
    list.sort_by_key(|e| std::cmp::Reverse(e.modified));
    let mut convs = Vec::new();
    for e in list {
        if ids.len() >= 10 {
            break;
        }
        if let Read1::Conv(c) = inspect(e) {
            ids.insert(c.entry.id.clone());
            convs.push(*c);
        }
    }
    sort(&mut convs);
    let mut seen = HashSet::new();
    let mut s = String::new();
    for c in convs.iter().filter(|c| seen.insert(c.entry.id.clone())) {
        s.push_str(&format!(
            "{}\t{} · {} · {} · {}\n",
            c.entry.id,
            when(c.stamp),
            account_label(&c.entry.account),
            assainir(&c.title, 48),
            short(&c.entry.id)
        ));
    }
    out(&s)?;
    Ok(0)
}

// ------------------------------------------------------------------ copie

/// `short` est-il le début exact de `long` (ou identique) ?
fn is_prefix(short: &Path, long: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(short)?, File::open(long)?);
    let mut left = a.metadata()?.len();
    if left > b.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    while left > 0 {
        let n = x.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        a.read_exact(&mut x[..n])?;
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
        left -= n as u64;
    }
    Ok(true)
}

fn ends_with_newline(p: &Path) -> io::Result<bool> {
    let mut f = File::open(p)?;
    if f.metadata()?.len() == 0 {
        return Ok(true);
    }
    f.seek(SeekFrom::End(-1))?;
    let mut b = [0u8];
    f.read_exact(&mut b)?;
    Ok(b[0] == b'\n')
}

/// Temporaire, relecture contre la source, puis renommage : la destination est l'ancien contenu ou
/// le nouveau complet, jamais un morceau. La date du fichier est celle de la copie, exprès : Claude
/// supprime les conversations dont le FICHIER a plus de 30 jours.
fn copy_verified(src: &Path, dst: &Path, whole_lines: bool) -> io::Result<()> {
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dst.with_file_name(format!(".{name}.baluchon-tmp-{}", std::process::id()));
    let done = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut t = options.open(&tmp)?;
        io::copy(&mut File::open(src)?, &mut t)?;
        t.flush()?;
        t.sync_all()?;
        // Une source encore en cours d'écriture peut avoir grandi : la copie doit en être le
        // début exact, et ne pas finir au milieu d'une ligne.
        if !is_prefix(&tmp, src)? || (whole_lines && !ends_with_newline(&tmp)?) {
            return Err(io::Error::other(
                "la copie relue ne correspond pas (conversation en cours d'écriture ?)",
            ));
        }
        fs::rename(&tmp, dst)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// Crée `dir` s'il manque ; refuse un lien, qui pourrait mener hors du compte (`~/.claude`).
fn own_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::other(format!(
            "{} est un lien ou un fichier : rien n'y est copié",
            dir.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir(dir),
        Err(e) => Err(e),
    }
}

/// Le dossier `<id>/` à côté de la conversation. Un fichier déjà là n'est remplacé que s'il est le
/// début de celui qu'on apporte : rien de ce que le compte avait en plus n'est perdu.
fn copy_side(src: &Path, dst: &Path, depth: usize) -> io::Result<()> {
    if depth > 6 || !is_real_dir(src) {
        return Ok(());
    }
    own_dir(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let kind = e.file_type()?;
        let to = dst.join(e.file_name());
        if kind.is_dir() {
            copy_side(&e.path(), &to, depth + 1)?;
        } else if kind.is_file() {
            match fs::symlink_metadata(&to) {
                Ok(m) if !m.is_file() || !is_prefix(&to, &e.path())? => {}
                _ => copy_verified(&e.path(), &to, false)?,
            }
        }
    }
    Ok(())
}

fn copy_conversation(src: &Entry, account_dir: &Path) -> io::Result<()> {
    own_dir(account_dir)?;
    let projects = account_dir.join("projects");
    own_dir(&projects)?;
    let project = projects.join(&src.project);
    own_dir(&project)?;
    // Le dossier d'abord, la conversation en dernier : listée, elle est complète.
    copy_side(&src.dir.join(&src.id), &project.join(&src.id), 0)?;
    copy_verified(&src.file, &project.join(format!("{}.jsonl", src.id)), true)
}

// ------------------------------------------------------------------ reprise

/// Sortie lue par le script : `clé<TAB>valeur` sur stdout, les phrases pour la personne sur
/// stderr.
pub fn resume(env: &Env, ext: &Arc<dyn Extension>, root: &Root, args: &ResumeArgs) -> Result<i32> {
    let sources = sources(env, root, args.machine);
    let accounts = folder::accounts(root);
    if let Some(a) = &args.with {
        if !accounts.contains(a) {
            return Err(CcpError::Usage(format!(
                "compte inconnu. Comptes disponibles : {}",
                accounts.join(", ")
            )));
        }
    }

    // Toutes les versions de la conversation demandée, la plus récente d'abord.
    let versions: Vec<Conv> = match &args.id {
        Some(prefix) => {
            // Cherchée par NOM de fichier : si ancienne soit-elle, on la trouve.
            let list = entries(&sources, |_| true, |id| id.starts_with(prefix));
            let Found {
                convs: v, ignored, ..
            } = newest(list, usize::MAX, |_| true);
            let exact = v.iter().any(|c| c.entry.id == *prefix);
            let v: Vec<Conv> = v
                .into_iter()
                .filter(|c| !exact || c.entry.id == *prefix)
                .collect();
            let ids: HashSet<&str> = v.iter().map(|c| c.entry.id.as_str()).collect();
            if ids.len() > 1 {
                let mut names: Vec<&str> = ids.into_iter().collect();
                names.sort_unstable();
                let more = if names.len() > 10 { ", …" } else { "" };
                names.truncate(10);
                return Err(CcpError::Usage(format!(
                    "plusieurs conversations commencent ainsi, précise : {}{more}",
                    names.join(", ")
                )));
            }
            if v.is_empty() {
                let why = if ignored > 0 {
                    "conversation illisible ou incomplète (peut-être en cours d'écriture)"
                } else {
                    "conversation introuvable"
                };
                return Err(CcpError::NotFound(format!(
                    "{why} : {}",
                    assainir(prefix, 60)
                )));
            }
            v
        }
        None => {
            // Dix suffisent : une copie toute fraîche d'un vieil échange ne le fait pas passer devant.
            let found = of_folder(&sources, &folder::current_dir()?, 10);
            if found.ignored > 0 {
                eprintln!(
                    "Fichiers illisibles ou tronqués, ignorés : {}",
                    found.ignored
                );
            }
            let Some(id) = found.convs.first().map(|c| c.entry.id.clone()) else {
                return Err(CcpError::NotFound(
                    "aucune conversation dans ce dossier. « baluchon conversations --tout » les montre toutes".into(),
                ));
            };
            // Toutes ses versions, même celles d'un compte plus anciennes que ces dix.
            let list = entries(&sources, |_| true, |other| other == id);
            newest(list, usize::MAX, |_| true).convs
        }
    };
    let source = &versions[0];
    let id = source.entry.id.as_str();

    // Le dossier d'où Claude saura la retrouver. Vérifié AVANT de copier quoi que ce soit.
    let here = folder::current_dir()?;
    let workdir = match &source.cwd {
        Some(d) => d.clone(),
        None if dir_matches(&source.entry.project, &slugs_of(&here)) => {
            plain_path(&here.to_string_lossy())
        }
        None => {
            return Err(CcpError::NotFound(
                "impossible de savoir de quel dossier vient cette conversation".into(),
            ))
        }
    };
    if !Path::new(&workdir).is_dir() || workdir.contains(['\n', '\r']) {
        return Err(CcpError::NotFound(format!(
            "le dossier de cette conversation n'existe plus : {}",
            assainir(&workdir, 300)
        )));
    }

    let account = match &args.with {
        Some(a) => a.clone(),
        // Le compte Baluchon qui a la version la plus récente, sinon celui que `lancer` prendrait.
        None => match versions.iter().find_map(|c| c.entry.account.clone()) {
            Some(a) => a,
            None => {
                let (picked, lines) = folder::pick(env, ext, root, &here)?;
                for l in lines.iter().filter(|_| args.accord.is_none()) {
                    eprintln!("{l}");
                }
                picked
                    .filter(|a| accounts.contains(a))
                    .ok_or_else(|| {
                        CcpError::NotFound(format!(
                            "aucun compte Baluchon pour la recevoir. Ajoute-en un, ou reprends-la avec « baluchon ici -- --resume {id} »"
                        ))
                    })?
            }
        },
    };
    let profile = root.profile(&Profile::parse(&account)?);
    let mine = versions.iter().find(|c| {
        c.entry.account.as_deref() == Some(account.as_str())
            && c.entry.project == source.entry.project
    });
    let from = account_label(&source.entry.account);
    // Un fichier illisible ou tronqué n'est pas dans `versions` : il ne doit pas être écrasé en
    // silence pour autant.
    let target = profile
        .dir
        .join("projects")
        .join(&source.entry.project)
        .join(format!("{id}.jsonl"));

    let io = |e: io::Error| CcpError::Internal(format!("lecture de la conversation : {e}"));
    // Après la question (`--accord`), la situation a déjà été décrite : on ne la répète pas.
    let say = |s: String| {
        if args.accord.is_none() {
            eprintln!("{s}");
        }
    };
    let need = match mine {
        _ if source.entry.account.as_deref() == Some(account.as_str()) => None,
        Some(m) if is_prefix(&source.entry.file, &m.entry.file).map_err(io)? => None,
        Some(m) if m.stamp >= source.stamp => {
            say(format!(
                "« {account} » a une version aussi récente ou plus récente ({}) que « {from} » ({}) : rien n'est copié.",
                when(m.stamp),
                when(source.stamp)
            ));
            None
        }
        Some(m) => {
            let loses = !is_prefix(&m.entry.file, &source.entry.file).map_err(io)?;
            say(format!(
                "« {account} » a déjà une copie de cette conversation, du {}. Celle de « {from} » date du {}.",
                when(m.stamp),
                when(source.stamp)
            ));
            if loses {
                say(format!("Attention : la copie de « {account} » contient des échanges que l'autre n'a pas. La remplacer les perd."));
            }
            Some(if loses {
                "remplacer-perte"
            } else {
                "remplacer"
            })
        }
        None if fs::symlink_metadata(&target).is_ok() => {
            say(format!("« {account} » a déjà un fichier pour cette conversation, mais il est illisible ou incomplet. L'écraser perd ce qu'il contient."));
            Some("ecraser")
        }
        None => {
            say(format!(
                "Cette conversation est dans « {from} » ({}, « {} »). « {account} » ne l'a pas : il faut la copier, l'original reste.",
                when(source.stamp),
                source.title
            ));
            Some("copier")
        }
    };

    if let Some(code) = need {
        // `--oui` accepte une copie, jamais la perte de ce que le compte a déjà.
        let loss = matches!(code, "remplacer-perte" | "ecraser");
        let agreed = args.accord.as_deref() == Some(code) || (args.yes && !loss);
        if !agreed {
            if args.yes {
                // Un fichier incomplet n'est pas une version qu'on pourrait proposer de reprendre.
                let other = if code == "ecraser" {
                    String::new()
                } else {
                    format!(", ou reprends sa version : baluchon lancer {account} -- --resume {id}")
                };
                return Err(CcpError::Usage(format!(
                    "--oui ne suffit pas pour perdre ce que « {account} » a déjà. Relance sans --oui pour choisir{other}"
                )));
            }
            say(format!(
                "Le premier message coûtera plus cher : « {account} » n'a rien en cache pour elle."
            ));
            if code != "copier" && lock::windows_open(&profile, None) {
                eprintln!("« {account} » a une fenêtre ouverte : si cette conversation y est, ferme-la d'abord.");
            }
            out(&format!(
                "action\tdemander\naccord\t{code}\ncompte\t{account}\nid\t{id}\ndossier\t{workdir}\n"
            ))?;
            return Ok(0);
        }
        say(format!(
            "Le premier message coûtera plus cher : « {account} » n'a rien en cache pour elle."
        ));
        copy_conversation(&source.entry, &profile.dir)
            .map_err(|e| CcpError::Internal(format!("copie impossible : {e}")))?;
        eprintln!("Conversation copiée dans « {account} » et relue.");
    }

    if identity(Path::new(&workdir)) != identity(&here) {
        eprintln!(
            "Cette conversation vient de {} : Claude s'ouvre là.",
            assainir(&workdir, 300)
        );
    }
    out(&format!(
        "action\tlancer\ncompte\t{account}\nid\t{id}\ndossier\t{workdir}\n"
    ))?;
    Ok(0)
}
