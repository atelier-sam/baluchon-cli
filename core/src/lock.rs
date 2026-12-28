//! Verrous de session d'un profil.
//!
//! Verrous OS (flock / LockFileEx) : ils disparaissent tout seuls à la mort du
//! processus, y compris sur une clé USB qu'on arrache (pas de pid fantôme, pas de
//! péremption par âge). Qui prend quoi (tableau complet : TECHNICAL.md, « Lancement ») :
//!
//! - `run` tient `.ccp-session.lock` en PARTAGÉ pendant toute la vie de Claude (plusieurs
//!   fenêtres sur le même compte), plus un fichier à lui, `.ccp-fenetre-<id>.<pid>`, en
//!   exclusif : c'est ce qui permet de savoir s'il reste une AUTRE fenêtre ;
//! - un renouvellement de jeton prend `.ccp-session.lock` en EXCLUSIF, sans attendre :
//!   jamais de renouvellement pendant une session (Claude lirait un refresh token déjà
//!   tourné), jamais de session lancée au milieu d'un renouvellement ;
//! - l'effacement prend aussi l'exclusif (et efface quand même s'il ne l'obtient pas).
//!
//! Un exclusif peut donc être un noyau d'avant 3.3.0 avec sa fenêtre (refus, code 5) ou
//! un geste bref (on attend). Le geste bref le dit par un marqueur daté, informatif :
//! `.ccp-renewing` (renouvellement) ou `.ccp-passage` (reprise, effacement).

use crate::error::{CcpError, Result};
use crate::root::ProfileDir;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Fichier retiré à la destruction (marqueur, ou fichier d'une fenêtre).
struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub struct SessionGuard {
    // WHY cet ordre : les champs sont détruits dans l'ordre de déclaration. Marqueur et
    // fichier de fenêtre sont retirés AVANT que le verrou de session soit rendu.
    passage: Option<Removed>,
    window: Option<(Removed, File)>,
    // Tenu pour sa durée de vie : fermer le fichier libère le verrou.
    file: Option<File>,
    shared: bool,
}

impl SessionGuard {
    fn new(file: Option<File>, shared: bool) -> Self {
        SessionGuard {
            passage: None,
            window: None,
            file,
            shared,
        }
    }

    /// Un lancement sans verrou sur un volume incompatible n'est pas exclusif.
    pub(crate) fn exclusive(&self) -> bool {
        self.file.is_some() && !self.shared
    }

    /// D'autres fenêtres sont ouvertes sur ce profil : rien qui exige l'exclusif (reprise d'un
    /// renouvellement) ne doit se faire sous ce garde.
    pub fn is_shared(&self) -> bool {
        self.shared
    }

    /// Exclusif -> partagé, une fois la reprise faite : d'autres fenêtres peuvent s'ouvrir.
    /// WHY rendre puis reprendre : la conversion sur place n'est pas définie (std) et diffère
    /// d'un système à l'autre. Le fichier de fenêtre, déjà pris, couvre l'intervalle : un
    /// effacement « dernière fenêtre » qui s'y glisse nous voit et s'abstient.
    pub fn partager(&mut self) -> Result<()> {
        if self.shared {
            return Ok(());
        }
        let Some(f) = self.file.as_ref() else {
            return Ok(());
        };
        let _ = f.unlock();
        let start = std::time::Instant::now();
        loop {
            match f.try_lock_shared() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if start.elapsed() < TRANSIENT_WAIT => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(CcpError::SessionBusy(
                        "ce compte est occupé par une autre fenêtre, réessaie".into(),
                    ))
                }
                Err(TryLockError::Error(_)) => break,
            }
        }
        self.passage = None;
        self.shared = true;
        Ok(())
    }
}

pub enum Acquire {
    Got(SessionGuard),
    /// Quelqu'un d'autre tient le verrou.
    Busy,
    /// Le volume ne sait pas verrouiller (certains montages réseau) : on ne
    /// peut ni protéger une session ni renouveler sans risque.
    Unsupported(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LockState {
    Free,
    /// Au moins une fenêtre est ouverte (ou autre détenteur).
    Session,
    /// Un renouvellement de jeton est en cours.
    Renewing,
}

const MARK_MAX_AGE: Duration = Duration::from_secs(30);
const TRANSIENT_WAIT: Duration = Duration::from_secs(15);
const WINDOW_PREFIX: &str = ".ccp-fenetre-";

fn open_lock(p: &ProfileDir) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(p.session_lock())
}

pub fn try_acquire(p: &ProfileDir) -> Acquire {
    let f = match open_lock(p) {
        Ok(f) => f,
        Err(e) => return Acquire::Unsupported(format!("verrou de session illisible : {e}")),
    };
    match f.try_lock() {
        Ok(()) => Acquire::Got(SessionGuard::new(Some(f), false)),
        Err(TryLockError::WouldBlock) => Acquire::Busy,
        Err(TryLockError::Error(e)) => {
            Acquire::Unsupported(format!("verrou indisponible sur ce volume : {e}"))
        }
    }
}

fn mark_fresh(path: PathBuf) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < MARK_MAX_AGE)
}

fn renewing_fresh(p: &ProfileDir) -> bool {
    mark_fresh(p.renewing_marker())
}

/// Un geste bref tient l'exclusif : il faut l'attendre, pas refuser.
fn transient_fresh(p: &ProfileDir) -> bool {
    renewing_fresh(p) || mark_fresh(p.passing_marker())
}

fn mark_passage(p: &ProfileDir) -> Option<Removed> {
    let path = p.passing_marker();
    std::fs::write(&path, b"").ok().map(|()| Removed(path))
}

/// Les fichiers de fenêtre du profil : `(identifiant de fenêtre, chemin)`.
fn window_files(p: &ProfileDir) -> Vec<(String, PathBuf)> {
    std::fs::read_dir(&p.dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix(WINDOW_PREFIX)?;
            let id = rest.split('.').next().unwrap_or_default().to_string();
            Some((id, e.path()))
        })
        .collect()
}

/// Ce fichier de fenêtre est-il tenu par un processus vivant ? Essai PARTAGÉ : deux lecteurs
/// simultanés ne se voient jamais l'un l'autre comme une fenêtre.
fn window_alive(path: &std::path::Path) -> bool {
    let Ok(f) = OpenOptions::new().read(true).open(path) else {
        return false;
    };
    matches!(f.try_lock_shared(), Err(TryLockError::WouldBlock))
}

/// Reste-t-il une fenêtre ouverte sur ce profil, autre que `sauf` ?
pub fn windows_open(p: &ProfileDir, sauf: Option<&str>) -> bool {
    window_files(p)
        .iter()
        .any(|(id, path)| sauf != Some(id.as_str()) && window_alive(path))
}

/// `BALUCHON_FENETRE` est posé par le script (son numéro de processus) : lui seul permet à la
/// fermeture de s'exclure elle-même du compte.
fn window_id() -> String {
    std::env::var("BALUCHON_FENETRE")
        .ok()
        .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "noyau".to_string())
}

/// Le fichier de CETTE fenêtre, tenu en exclusif tant qu'elle vit.
fn open_window(p: &ProfileDir, id: &str) -> Option<(Removed, File)> {
    let path = p
        .dir
        .join(format!("{WINDOW_PREFIX}{id}.{}", std::process::id()));
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .ok()?;
    // Bloquant sans risque : le nom porte notre pid, seule une sonde d'un instant peut le tenir.
    f.lock().ok()?;
    Some((Removed(path), f))
}

fn exclusive_held(p: &ProfileDir) -> bool {
    let Ok(f) = OpenOptions::new().read(true).open(p.session_lock()) else {
        return false;
    };
    // Un verrou PARTAGÉ échoue contre un exclusif et réussit contre un autre
    // partagé : deux `status` simultanés ne se voient pas comme « occupé ».
    matches!(f.try_lock_shared(), Err(TryLockError::WouldBlock))
}

/// Qui tient le profil ? Lecture seule : ne crée aucun fichier.
pub fn state(p: &ProfileDir) -> LockState {
    let exclusive = exclusive_held(p);
    if exclusive && renewing_fresh(p) {
        LockState::Renewing
    } else if exclusive || windows_open(p, None) {
        LockState::Session
    } else {
        LockState::Free
    }
}

/// Marqueur « renouvellement en cours », retiré à la destruction.
pub struct RenewingMark<'a> {
    p: &'a ProfileDir,
}

impl<'a> RenewingMark<'a> {
    pub fn set(p: &'a ProfileDir) -> Self {
        let _ = std::fs::write(p.renewing_marker(), b"");
        RenewingMark { p }
    }
}

impl Drop for RenewingMark<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.p.renewing_marker());
    }
}

enum Outcome {
    Got(SessionGuard),
    /// Le verrou reste tenu après l'attente : `transient` dit si c'était (encore)
    /// un geste bref (renouvellement, effacement), sinon une session ouverte.
    HeldByOther {
        transient: bool,
    },
    Unsupported(String),
}

/// Prend l'EXCLUSIF en patientant : un geste bref concurrent est attendu
/// (≤ 15 s) ; un détenteur de session est confirmé après quelques essais courts
/// (un `status` simultané ne tient son verrou partagé que quelques microsecondes).
fn acquire_patiently(p: &ProfileDir) -> Outcome {
    let start = std::time::Instant::now();
    let mut quick_retries = 0;
    loop {
        match try_acquire(p) {
            Acquire::Got(g) => return Outcome::Got(g),
            Acquire::Unsupported(why) => return Outcome::Unsupported(why),
            Acquire::Busy => {
                let transient = transient_fresh(p);
                if transient && start.elapsed() < TRANSIENT_WAIT {
                    std::thread::sleep(Duration::from_millis(200));
                } else if quick_retries < 4 && !transient {
                    quick_retries += 1;
                    std::thread::sleep(Duration::from_millis(120));
                } else {
                    return Outcome::HeldByOther { transient };
                }
            }
        }
    }
}

fn unlocked_session(why: &str) -> SessionGuard {
    eprintln!("baluchon-core : {why} — session lancée sans verrou (renouvellement automatique désactivé pour ce profil).");
    SessionGuard::new(None, false)
}

/// Verrou pour `run`. Première fenêtre : garde EXCLUSIF (l'appelant fait la reprise puis
/// appelle `partager`). Les suivantes : garde PARTAGÉ. Un geste bref est attendu (≤ 15 s) ; un
/// exclusif sans marqueur est un noyau d'avant 3.3.0 : refusé (code 5).
pub fn acquire_for_run(p: &ProfileDir) -> Result<SessionGuard> {
    let f = match open_lock(p) {
        Ok(f) => f,
        Err(e) => {
            return Ok(unlocked_session(&format!(
                "verrou de session illisible : {e}"
            )))
        }
    };
    let start = std::time::Instant::now();
    let mut quick_retries = 0;
    let mut alone_retries = 0;
    let unsupported = |e| unlocked_session(&format!("verrou indisponible sur ce volume : {e}"));
    // Déclarée AVANT de prendre le verrou : la fermeture d'une autre fenêtre, pendant qu'on
    // l'attend, nous voit déjà et garde la connexion. Retirée toute seule en cas de refus.
    let id = window_id();
    let window = open_window(p, &id);
    loop {
        match f.try_lock() {
            Ok(()) => {
                let mut g = SessionGuard::new(Some(f), false);
                g.passage = mark_passage(p);
                g.window = window;
                return Ok(g);
            }
            Err(TryLockError::Error(e)) => return Ok(unsupported(e)),
            Err(TryLockError::WouldBlock) => {}
        }
        match f.try_lock_shared() {
            Ok(()) => {
                // Personne d'ouvert : l'exclusif a buté sur une sonde d'un instant. On le
                // redemande, pour que la reprise d'une extension ne soit pas sautée.
                if alone_retries < 3 && !windows_open(p, Some(&id)) {
                    alone_retries += 1;
                    let _ = f.unlock();
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                let mut g = SessionGuard::new(Some(f), true);
                g.window = window;
                return Ok(g);
            }
            Err(TryLockError::Error(e)) => return Ok(unsupported(e)),
            Err(TryLockError::WouldBlock) => {}
        }
        let transient = transient_fresh(p);
        if transient && start.elapsed() < TRANSIENT_WAIT {
            std::thread::sleep(Duration::from_millis(200));
        } else if quick_retries < 4 && !transient {
            quick_retries += 1;
            std::thread::sleep(Duration::from_millis(120));
        } else {
            return Err(CcpError::SessionBusy(
                "ce compte est déjà ouvert dans une autre fenêtre".into(),
            ));
        }
    }
}

/// Résultat de la prise du verrou par `purge`.
pub enum PurgeLock {
    /// Verrou pris : plus aucun renouvellement ni aucune fenêtre neuve ne peut
    /// réécrire d'identifiants tant que ce garde vit.
    Held(SessionGuard),
    /// Le dossier du profil n'existe pas : rien à protéger ni à effacer en fichier.
    NoFolder,
    /// Un Claude ouvert tient le verrou de session : on purge quand même.
    SessionOpen,
    /// Un renouvellement tenait encore le verrou après 15 s : on purge quand même.
    RenewalStuck,
    /// Le volume ne sait pas verrouiller : on purge sans verrou.
    Unsupported(String),
    /// « Dernière fenêtre » seulement : une autre fenêtre est ouverte, on ne purge PAS.
    OpenElsewhere,
}

/// Lu SANS suivre les liens : un lien (`config/pro -> ~/.claude`) n'est pas un dossier de
/// profil, et y créer un verrou écrirait dans sa cible. `try_acquire` crée le fichier de
/// verrou : on ne ressuscite pas non plus un dossier de profil disparu.
fn has_folder(p: &ProfileDir) -> bool {
    std::fs::symlink_metadata(&p.dir).is_ok_and(|m| m.is_dir())
}

/// Sous l'exclusif, aucun `run` ne peut créer de fichier de fenêtre : ceux que personne ne
/// tient sont des restes de fenêtres tuées.
fn held_for_purge(p: &ProfileDir, mut g: SessionGuard) -> PurgeLock {
    g.passage = mark_passage(p);
    for (_, path) in window_files(p) {
        if !window_alive(&path) {
            let _ = std::fs::remove_file(path);
        }
    }
    PurgeLock::Held(g)
}

/// Verrou pour `purge`. Contrairement à `run`, un verrou tenu par une session
/// n'EMPÊCHE pas l'effacement (un invité qui part doit partir sans identifiants) :
/// l'appelant le signale. Un renouvellement en cours est attendu d'abord, sinon il
/// réécrirait des identifiants juste après l'effacement.
pub fn acquire_for_purge(p: &ProfileDir) -> PurgeLock {
    if !has_folder(p) {
        return PurgeLock::NoFolder;
    }
    match acquire_patiently(p) {
        Outcome::Got(g) => held_for_purge(p, g),
        Outcome::HeldByOther { transient: false } => PurgeLock::SessionOpen,
        Outcome::HeldByOther { transient: true } => PurgeLock::RenewalStuck,
        Outcome::Unsupported(why) => PurgeLock::Unsupported(why),
    }
}

/// Verrou pour l'effacement automatique d'un poste invité : seulement quand la DERNIÈRE
/// fenêtre du compte se ferme. `sauf` = la fenêtre qui se ferme (son Claude peut encore être
/// en train de sortir) ; `None` = n'exclure personne (le guetteur attend la fin de tous).
pub fn acquire_for_last_window(p: &ProfileDir, sauf: Option<&str>) -> PurgeLock {
    if !has_folder(p) {
        return PurgeLock::NoFolder;
    }
    if windows_open(p, sauf) {
        return PurgeLock::OpenElsewhere;
    }
    let lock = match acquire_patiently(p) {
        Outcome::Got(g) => {
            // Relu sous le verrou : une fenêtre entrée entre-temps (bascule exclusif -> partagé).
            if windows_open(p, sauf) {
                return PurgeLock::OpenElsewhere;
            }
            return held_for_purge(p, g);
        }
        Outcome::HeldByOther { transient: false } => {
            // Un exclusif sans marqueur = fenêtre d'un noyau d'avant. Un partagé sans autre
            // fenêtre = la nôtre qui finit de sortir (si on peut la nommer).
            if exclusive_held(p) || sauf.is_none() {
                PurgeLock::OpenElsewhere
            } else {
                PurgeLock::SessionOpen
            }
        }
        Outcome::HeldByOther { transient: true } => PurgeLock::RenewalStuck,
        Outcome::Unsupported(why) => PurgeLock::Unsupported(why),
    };
    if windows_open(p, sauf) {
        PurgeLock::OpenElsewhere
    } else {
        lock
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::{PathStyle, Profile, Root};

    fn pdir(t: &tempfile::TempDir) -> ProfileDir {
        let r = Root::new(t.path().to_str().unwrap(), PathStyle::Unix).unwrap();
        let p = r.profile(&Profile::parse("p").unwrap());
        std::fs::create_dir_all(&p.dir).unwrap();
        p
    }

    #[test]
    fn exclusive_excludes_everyone_and_releases_on_drop() {
        let t = tempfile::tempdir().unwrap();
        let p = pdir(&t);
        assert_eq!(state(&p), LockState::Free);
        let Acquire::Got(g) = try_acquire(&p) else {
            panic!("verrou attendu")
        };
        assert!(matches!(try_acquire(&p), Acquire::Busy));
        assert_eq!(state(&p), LockState::Session);
        drop(g);
        assert_eq!(state(&p), LockState::Free);
        assert!(matches!(try_acquire(&p), Acquire::Got(_)));
    }

    /// Un lien n'est pas un dossier de profil : pas de verrou, et surtout aucun
    /// `.ccp-lock` créé dans la cible du lien.
    #[cfg(unix)]
    #[test]
    fn purge_lock_never_creates_a_lock_file_inside_a_link_target() {
        let t = tempfile::tempdir().unwrap();
        let cible = t.path().join("hors-installation");
        std::fs::create_dir_all(&cible).unwrap();
        let r = Root::new(t.path().join("inst").to_str().unwrap(), PathStyle::Unix).unwrap();
        let p = r.profile(&Profile::parse("pro").unwrap());
        std::fs::create_dir_all(p.dir.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&cible, &p.dir).unwrap();
        assert!(matches!(acquire_for_purge(&p), PurgeLock::NoFolder));
        let reste: Vec<_> = std::fs::read_dir(&cible).unwrap().flatten().collect();
        assert!(
            reste.is_empty(),
            "rien n'a été créé dans la cible : {reste:?}"
        );
    }

    #[test]
    fn renewing_marker_changes_the_reported_state() {
        let t = tempfile::tempdir().unwrap();
        let p = pdir(&t);
        let Acquire::Got(_g) = try_acquire(&p) else {
            panic!()
        };
        {
            let _m = RenewingMark::set(&p);
            assert_eq!(state(&p), LockState::Renewing);
        }
        assert_eq!(state(&p), LockState::Session);
    }

    #[test]
    fn status_style_shared_probes_do_not_block_each_other_or_run() {
        let t = tempfile::tempdir().unwrap();
        let p = pdir(&t);
        // `state` n'est pas un détenteur durable : `run` obtient le verrou juste après.
        assert_eq!(state(&p), LockState::Free);
        assert!(matches!(try_acquire(&p), Acquire::Got(_)));
    }

    #[test]
    fn run_acquire_refuses_a_held_session_with_code_5() {
        let t = tempfile::tempdir().unwrap();
        let p = pdir(&t);
        let _held = match try_acquire(&p) {
            Acquire::Got(g) => g,
            _ => panic!(),
        };
        let err = acquire_for_run(&p).err().expect("refus attendu");
        assert_eq!(err.exit_code(), 5);
        assert!(err.to_string().contains("déjà ouvert"));
    }
}
