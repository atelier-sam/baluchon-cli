//! `folder` : un compte par dossier.
//!
//! Les liens vivent dans `config/.dossiers` (une ligne `compte<TAB>chemin`), JAMAIS dans le
//! dossier de la personne : rien n'apparaît dans ses projets ni dans son dépôt. Le point initial
//! tient le fichier hors de la liste des comptes.
//!
//! Un lien vaut pour les sous-dossiers, le plus précis gagne. Deux chemins se comparent par
//! l'IDENTITÉ du dossier et non par le texte : liens symboliques, majuscules sur un disque qui
//! les ignore et accents composés ou non désignent le même dossier.

use crate::atomic;
use crate::cli::{self, out};
use crate::env::Env;
use crate::error::{CcpError, Result};
use crate::ext::Extension;
use crate::root::Root;
use crate::status::ProbeOpts;
use clap::Subcommand;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Subcommand, Debug)]
pub enum FolderCmd {
    /// Le compte du dossier courant et d'où il vient.
    Show,
    /// Lie le dossier courant (et ses sous-dossiers) à un compte.
    Set { account: String },
    /// Retire le lien du dossier courant.
    Forget,
    /// Tous les dossiers liés.
    List,
    /// Le compte à ouvrir sans nom : 1re ligne le compte, les suivantes l'explication.
    Pick,
}

/// Ce qui identifie un dossier sur CE système.
#[cfg(unix)]
pub type Identity = (u64, u64);
#[cfg(not(unix))]
pub type Identity = String;

#[cfg(unix)]
pub fn identity(p: &Path) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

/// Sous Windows, `canonicalize` rend la casse du disque et résout les jonctions.
#[cfg(not(unix))]
pub fn identity(p: &Path) -> Option<Identity> {
    std::fs::canonicalize(p)
        .ok()
        .map(|c| c.to_string_lossy().to_lowercase())
}

/// Le préfixe `\\?\` de `canonicalize` (Windows) n'a rien à faire à l'écran ni dans un `cd`.
pub fn plain_path(p: &str) -> String {
    if let Some(unc) = p.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    p.strip_prefix(r"\\?\").unwrap_or(p).to_string()
}

pub fn current_dir() -> Result<PathBuf> {
    std::env::current_dir()
        .map_err(|e| CcpError::Internal(format!("dossier courant illisible : {e}")))
}

/// Les comptes qu'on peut nommer : même règle de caractères que `valid_name` du script.
pub fn accounts(root: &Root) -> Vec<String> {
    if root.profiles_dir_is_link() {
        return Vec::new();
    }
    root.list_profiles()
        .iter()
        .map(|p| p.to_string())
        .filter(|n| {
            n.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Link {
    account: String,
    path: String,
}

fn links_file(root: &Root) -> PathBuf {
    root.profiles_dir().join(".dossiers")
}

fn load(root: &Root) -> Result<Vec<Link>> {
    let text = match std::fs::read_to_string(links_file(root)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        // WHY une erreur et pas « aucun lien » : réécrire ensuite effacerait tous les liens.
        Err(e) => {
            return Err(CcpError::Internal(format!(
                "liste des dossiers illisible : {e}"
            )))
        }
    };
    Ok(text
        .lines()
        .filter_map(|l| {
            let (account, path) = l.split_once('\t')?;
            (!account.is_empty() && !path.is_empty()).then(|| Link {
                account: account.to_string(),
                path: path.to_string(),
            })
        })
        .collect())
}

fn save(root: &Root, links: &[Link]) -> Result<()> {
    if root.profiles_dir_is_link() {
        return Err(CcpError::Internal(
            "config est un lien symbolique : rien n'est écrit".into(),
        ));
    }
    std::fs::create_dir_all(root.profiles_dir())?;
    let text: String = links
        .iter()
        .map(|l| format!("{}\t{}\n", l.account, l.path))
        .collect();
    atomic::write_atomic(&links_file(root), text.as_bytes())?;
    Ok(())
}

/// Le lien qui couvre `dir` : `(rang, exact)`. On remonte du dossier vers la racine, le premier
/// ancêtre lié gagne : c'est le plus précis.
fn covering(links: &[Link], dir: &Path) -> Option<(usize, bool)> {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let known: Vec<Option<Identity>> = links.iter().map(|l| identity(Path::new(&l.path))).collect();
    dir.ancestors().enumerate().find_map(|(depth, anc)| {
        let here = identity(anc)?;
        // Le dernier écrit gagne.
        let i = known.iter().rposition(|k| k.as_ref() == Some(&here))?;
        Some((i, depth == 0))
    })
}

/// Le compte à ouvrir sans nom, avec la phrase qui le dit : CC_PROFILE, dossier, recommandé,
/// défaut. `None` = Baluchon n'a aucun compte.
pub fn pick(
    env: &Env,
    ext: &Arc<dyn Extension>,
    root: &Root,
    dir: &Path,
) -> Result<(Option<String>, Vec<String>)> {
    let mut lines = Vec::new();
    let known = accounts(root);
    if let Ok(v) = std::env::var("CC_PROFILE") {
        if !v.trim().is_empty() {
            let v = v.trim().to_string();
            lines.push(format!("Compte « {v} » : demandé par CC_PROFILE."));
            return Ok((Some(v), lines));
        }
    }
    let links = load(root)?;
    if let Some((i, exact)) = covering(&links, dir) {
        let l = &links[i];
        if known.contains(&l.account) {
            let from = if exact {
                "lié à ce dossier".to_string()
            } else {
                format!("lié au dossier {}", baluchon_texte::assainir(&l.path, 200))
            };
            lines.push(format!("Compte « {} » : {from}.", l.account));
            return Ok((Some(l.account.clone()), lines));
        }
        lines.push(format!(
            "Ce dossier est lié au compte « {} », qui n'existe plus : je passe à la suite.",
            baluchon_texte::assainir(&l.account, 60)
        ));
    }
    if let [only] = known.as_slice() {
        lines.push(format!("Compte « {only} » : le seul de Baluchon."));
        return Ok((Some(only.clone()), lines));
    }
    let deps = cli::make_deps(env, ext);
    let report = cli::build_report(&deps, root, &ProbeOpts::offline());
    if let Some(best) = report.recommended.filter(|n| known.contains(n)) {
        lines.push(format!(
            "Compte « {best} » : recommandé, c'est celui qui a le plus de marge."
        ));
        return Ok((Some(best), lines));
    }
    let active = root.active_profile();
    if known.contains(&active) {
        lines.push(format!("Compte « {active} » : ton compte par défaut."));
        return Ok((Some(active), lines));
    }
    let first = known.first().cloned();
    if let Some(f) = &first {
        lines.push(format!(
            "Compte « {f} » : le premier de la liste (aucun compte par défaut)."
        ));
    }
    Ok((first, lines))
}

pub fn run(env: &Env, ext: &Arc<dyn Extension>, root: &Root, cmd: FolderCmd) -> Result<i32> {
    let known = accounts(root);
    let gone = |a: &str| {
        if known.iter().any(|k| k == a) {
            ""
        } else {
            " (compte supprimé)"
        }
    };
    let clean = |s: &str| baluchon_texte::assainir(s, 400);
    match cmd {
        FolderCmd::Pick => {
            let (account, lines) = pick(env, ext, root, &current_dir()?)?;
            let mut s = account.unwrap_or_default();
            s.push('\n');
            for l in lines {
                s.push_str(&l);
                s.push('\n');
            }
            out(&s)?;
        }
        FolderCmd::Show => {
            let links = load(root)?;
            match covering(&links, &current_dir()?) {
                Some((i, exact)) => {
                    let l = &links[i];
                    let from = if exact {
                        "lié à ce dossier".to_string()
                    } else {
                        format!("hérité du dossier {}", clean(&l.path))
                    };
                    out(&format!(
                        "Compte « {} »{} : {from}.\n",
                        clean(&l.account),
                        gone(&l.account)
                    ))?;
                }
                None => out("Aucun compte lié à ce dossier. « baluchon lancer » prend le compte recommandé, sinon le compte par défaut.\n")?,
            }
        }
        FolderCmd::Set { account } => {
            if !known.contains(&account) {
                return Err(CcpError::Usage(format!(
                    "compte inconnu. Comptes disponibles : {}",
                    known.join(", ")
                )));
            }
            let dir = std::fs::canonicalize(current_dir()?)?;
            let path = dir
                .to_str()
                .map(plain_path)
                .filter(|p| !p.contains(['\n', '\r']))
                .ok_or_else(|| {
                    CcpError::Usage("le nom de ce dossier ne peut pas être enregistré".into())
                })?;
            let mut links = load(root)?;
            let here = identity(&dir);
            links.retain(|l| l.path != path && identity(Path::new(&l.path)) != here);
            links.push(Link {
                account: account.clone(),
                path: path.clone(),
            });
            save(root, &links)?;
            out(&format!(
                "Le dossier {} et ses sous-dossiers ouvrent le compte « {account} ».\n",
                clean(&path)
            ))?;
        }
        FolderCmd::Forget => {
            let mut links = load(root)?;
            let dir = current_dir()?;
            match covering(&links, &dir) {
                Some((_, true)) => {
                    let here = identity(&dir);
                    links.retain(|l| identity(Path::new(&l.path)) != here);
                    save(root, &links)?;
                    out("Lien retiré : ce dossier n'a plus de compte à lui.\n")?;
                }
                Some((i, false)) => {
                    return Err(CcpError::NotFound(format!(
                        "ce dossier n'a pas de lien à lui, il suit {}. Place-toi dans ce dossier pour l'oublier.",
                        clean(&links[i].path)
                    )))
                }
                None => return Err(CcpError::NotFound("aucun lien à retirer ici".into())),
            }
        }
        FolderCmd::List => {
            let mut links = load(root)?;
            links.sort_by(|a, b| a.path.cmp(&b.path));
            if links.is_empty() {
                out("Aucun dossier lié.\n")?;
            }
            for l in &links {
                let missing = if Path::new(&l.path).is_dir() {
                    ""
                } else {
                    " (dossier absent)"
                };
                out(&format!(
                    "{}{}  {}{missing}\n",
                    clean(&l.account),
                    gone(&l.account),
                    clean(&l.path)
                ))?;
            }
        }
    }
    Ok(0)
}
