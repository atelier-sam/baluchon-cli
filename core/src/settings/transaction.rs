//! Le journal ne devient visible qu'après relecture de toutes les sauvegardes.
//! Un fichier numéroté qui a quitté la préparation a été installé par rename.
//! Refaire le retour en arrière après une seconde coupure est donc sans effet
//! sur les fichiers déjà restaurés ou jamais remplacés.
use super::{
    destination, digest, read_optional, show, writable, Content, Plan, BACKUP_DIR, DIRS, FILES,
    PLUGIN_DIRS, PLUGIN_FILES,
};
use crate::atomic::{
    free_bytes, rename_durable, sync_parent, write_atomic, write_with_permissions,
};
use crate::error::{CcpError, Result};
use crate::root::ProfileDir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

const WORK: &str = ".baluchon-reglages-preparation";
const JOURNAL: &str = ".baluchon-reglages-journal.json";

#[derive(Serialize, Deserialize)]
struct Change {
    rel: PathBuf,
    old: Option<[u8; 32]>,
    new: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Journal {
    stamp: String,
    files: Vec<Change>,
    dirs: Vec<PathBuf>,
}

fn changed(path: &Path) -> CcpError {
    CcpError::Internal(format!(
        "{} a changé pendant la copie, relance la commande",
        show(path)
    ))
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn pending(p: &ProfileDir) -> Result<bool> {
    Ok(exists(&p.dir.join(JOURNAL))? || exists(&p.dir.join(WORK))?)
}

// Un journal lu sur un support amovible n'autorise jamais un chemin arbitraire.
fn allowed(rel: &Path) -> bool {
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return false;
    }
    rel == Path::new("settings.json")
        || FILES.iter().any(|f| rel == Path::new(f))
        || DIRS.iter().any(|d| rel.starts_with(d))
        || rel.strip_prefix("plugins").is_ok_and(|rest| {
            PLUGIN_FILES.iter().any(|f| rest == Path::new(f))
                || PLUGIN_DIRS.iter().any(|d| rest.starts_with(d))
        })
}

fn cleanup(work: &Path) -> Result<()> {
    if !exists(work)? {
        return Ok(());
    }
    if !fs::symlink_metadata(work)?.is_dir() {
        return Err(changed(work));
    }
    // Même après une coupure pendant la préparation, ne retirer que nos fichiers.
    for e in fs::read_dir(work)? {
        let e = e?;
        if !e.file_type()?.is_file()
            || !e
                .file_name()
                .to_string_lossy()
                .strip_prefix("fichier-")
                .is_some_and(|n| n.parse::<usize>().is_ok())
        {
            return Err(changed(work));
        }
        fs::remove_file(e.path())?;
    }
    fs::remove_dir(work)?;
    Ok(())
}

pub(crate) fn recover(p: &ProfileDir) -> Result<()> {
    let dir = &p.dir;
    let work = dir.join(WORK);
    let path = dir.join(JOURNAL);
    let Some(bytes) = read_optional(&path)? else {
        return cleanup(&work);
    };
    let invalid =
        || CcpError::Internal("journal de copie illisible, sauvegardes conservées".into());
    let journal: Journal = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if journal.stamp.is_empty()
        || !journal
            .stamp
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'-')
        || !journal.files.iter().all(|f| allowed(&f.rel))
        || !fs::symlink_metadata(&work)?.is_dir()
    {
        return Err(invalid());
    }
    let mut conflict = None;
    for (i, f) in journal.files.iter().enumerate().rev() {
        if exists(&work.join(format!("fichier-{i}")))? {
            continue;
        }
        let current = destination(dir, &f.rel)?.as_deref().map(digest);
        if current == f.old {
            continue;
        }
        if current != Some(f.new) {
            // Une édition postérieure à la coupure appartient à la personne.
            conflict = Some(changed(&f.rel));
            continue;
        }
        let dest = dir.join(&f.rel);
        if let Some(old) = f.old {
            let backup = Path::new(BACKUP_DIR).join(&journal.stamp).join(&f.rel);
            if destination(dir, &backup)?.as_deref().map(digest) != Some(old) {
                return Err(invalid());
            }
            if destination(dir, &f.rel)?.as_deref().map(digest) != current {
                return Err(changed(&f.rel));
            }
            rename_durable(&dir.join(backup), &dest)?;
        } else {
            fs::remove_file(&dest)?;
            sync_parent(&dest)?;
        }
    }
    for rel in journal.dirs.iter().rev() {
        if journal
            .files
            .iter()
            .any(|f| f.rel.starts_with(rel) && f.rel != *rel)
            && writable(dir, &rel.join("verification"))
        {
            // Un dossier rempli entre-temps doit rester en place.
            let _ = fs::remove_dir(dir.join(rel));
        }
    }
    if let Some(e) = conflict {
        return Err(e);
    }
    fs::remove_file(&path)?;
    sync_parent(&path)?;
    cleanup(&work)?;
    eprintln!("Copie interrompue. Les anciens réglages ont été remis.");
    Ok(())
}

fn make_journal(dir: &Path, plan: &Plan) -> Result<Journal> {
    let mut needed = 0u64;
    let mut dirs = std::collections::BTreeSet::new();
    let mut files = Vec::new();
    for item in &plan.items {
        if !allowed(&item.rel) || !writable(dir, &item.rel) {
            return Err(changed(&item.rel));
        }
        let dest = dir.join(&item.rel);
        // Marge pour les blocs incomplets, les répertoires et le journal.
        needed = needed.saturating_add(item.len).saturating_add(8192);
        if item.old.is_some() {
            needed = needed.saturating_add(fs::metadata(dest)?.len());
        } else {
            for ancestor in item.rel.ancestors().skip(1) {
                if ancestor.as_os_str().is_empty()
                    || dirs.contains(ancestor)
                    || exists(&dir.join(ancestor))?
                {
                    break;
                }
                dirs.insert(ancestor.to_owned());
            }
        }
        files.push(Change {
            rel: item.rel.clone(),
            old: item.old,
            new: item.sha,
        });
    }
    if free_bytes(dir)? < needed {
        return Err(CcpError::Internal(
            "Pas assez de place pour la copie et ses sauvegardes.".into(),
        ));
    }
    let stamp = format!("{}-{}", crate::env::now_s(), std::process::id());
    Ok(Journal {
        stamp,
        files,
        dirs: dirs.into_iter().collect(),
    })
}

fn prepare(dir: &Path, plan: &Plan, journal: &Journal) -> Result<()> {
    let work = dir.join(WORK);
    crate::privdir::create_private_dir(&work)?;
    let backup = Path::new(BACKUP_DIR).join(&journal.stamp);
    if plan.items.iter().any(|f| f.old.is_some()) {
        if !writable(dir, &backup.join("verification")) {
            return Err(changed(&backup));
        }
        fs::create_dir_all(dir.join(BACKUP_DIR))?;
        crate::privdir::create_private_dir(&dir.join(&backup))?;
        sync_parent(&dir.join(&backup))?;
    }
    let mut parents = std::collections::BTreeSet::new();
    for (i, item) in plan.items.iter().enumerate() {
        let bytes = match &item.content {
            Content::Bytes(b) => std::borrow::Cow::Borrowed(b.as_slice()),
            Content::File(path) => std::borrow::Cow::Owned(fs::read(path)?),
        };
        if digest(&bytes) != item.sha {
            return Err(changed(&item.rel));
        }
        let temp = work.join(format!("fichier-{i}"));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&temp)?;
        file.write_all(&bytes)?;
        #[cfg(unix)]
        if let Some(mode) = item.mode {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        file.sync_all()?;
        drop(file);
        if let Some(old) = item.old {
            let data = destination(dir, &item.rel)?.ok_or_else(|| changed(&item.rel))?;
            if digest(&data) != old {
                return Err(changed(&item.rel));
            }
            let rel = backup.join(&item.rel);
            if !writable(dir, &rel) {
                return Err(changed(&rel));
            }
            let keep = dir.join(&rel);
            let parent = keep.parent().ok_or_else(|| changed(&rel))?;
            fs::create_dir_all(parent)?;
            // Le fsync du fichier ne couvre pas les nouveaux dossiers parents.
            for path in parent.ancestors().take_while(|p| *p != dir) {
                if !parents.insert(path.to_owned()) {
                    break;
                }
            }
            let permissions = fs::metadata(dir.join(&item.rel))?.permissions();
            write_with_permissions(&keep, &data, Some(permissions))?;
            if digest(&fs::read(&keep)?) != old {
                return Err(changed(&rel));
            }
        }
    }
    for path in parents.iter().rev() {
        sync_parent(path)?;
    }
    sync_parent(&work.join("fichier-0"))?;
    let bytes = serde_json::to_vec(journal)
        .map_err(|_| CcpError::Internal("journal de copie impossible à écrire".into()))?;
    write_atomic(&dir.join(JOURNAL), &bytes)?;
    Ok(())
}

fn install(dir: &Path, journal: &Journal) -> Result<()> {
    for f in &journal.dirs {
        if !writable(dir, &f.join("verification")) {
            return Err(changed(f));
        }
        fs::create_dir(dir.join(f))?;
        sync_parent(&dir.join(f))?;
    }
    for (i, f) in journal.files.iter().enumerate() {
        let staged = dir.join(WORK).join(format!("fichier-{i}"));
        if !fs::symlink_metadata(dir.join(WORK))?.is_dir()
            || read_optional(&staged)?.as_deref().map(digest) != Some(f.new)
            || destination(dir, &f.rel)?.as_deref().map(digest) != f.old
        {
            return Err(changed(&f.rel));
        }
        rename_durable(&staged, &dir.join(&f.rel))?;
        sync_parent(&staged)?;
    }
    fs::remove_file(dir.join(JOURNAL))?;
    sync_parent(&dir.join(JOURNAL))?;
    cleanup(&dir.join(WORK))
}

pub(super) fn apply(plan: &Plan, to: &ProfileDir) -> Result<usize> {
    let journal = make_journal(&to.dir, plan)?;
    if let Err(e) = prepare(&to.dir, plan, &journal).and_then(|()| install(&to.dir, &journal)) {
        if let Err(rollback) = recover(to) {
            return Err(CcpError::Internal(format!(
                "{e}. Restauration incomplète : {rollback}. Journal et sauvegardes à vérifier."
            )));
        }
        return Err(e);
    }
    Ok(plan.items.len())
}
