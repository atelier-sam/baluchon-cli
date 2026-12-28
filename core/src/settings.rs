//! `settings copy` : reprendre les réglages d'un compte dans un autre, sans rien emporter qui
//! serve à se connecter.
//!
//! On copie ce qui est NOMMÉ ici, jamais « tout sauf » : identifiants, `.claude.json`,
//! conversations et historique ne sont pas dans la liste, donc jamais lus. Ce qui est dans la
//! liste est ensuite filtré (`secrets`). Les liens symboliques ne sont jamais suivis.
//!
//! En deux temps, comme `resume` : sans `--accord`, on décrit sur stderr et on rend un code ;
//! avec, on recalcule tout et on n'écrit que si le code est le même.

mod transaction;
use crate::env::Env;
use crate::error::{CcpError, Result};
use crate::folder;
use crate::lock::{self, Acquire, LockState};
use crate::root::{Profile, ProfileDir, Root};
use crate::secrets;
use baluchon_texte::assainir;
use clap::{Args, Subcommand};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use transaction::apply;
pub(crate) use transaction::recover;

const MACHINE: &str = "ordinateur";
/// L'ancien contenu de ce qu'on remplace, dans le compte d'arrivée.
const BACKUP_DIR: &str = ".baluchon-reglages-avant";
/// Au-delà, un fichier n'est pas relu, donc pas copié.
const MAX_FILE: u64 = 20 * 1024 * 1024;
const MAX_DEPTH: usize = 20;

const FILES: &[&str] = &["CLAUDE.md", "keybindings.json"];
const DIRS: &[&str] = &[
    "skills",
    "agents",
    "commands",
    "output-styles",
    "rules",
    "themes",
];
const PLUGIN_FILES: &[&str] = &["installed_plugins.json", "known_marketplaces.json"];
const PLUGIN_DIRS: &[&str] = &["cache", "marketplaces"];

/// Les réglages repris. Tout ce qui n'est pas ici reste dans le compte d'origine.
const KEPT: &[&str] = &[
    "agent",
    "agentPushNotifEnabled",
    "alwaysThinkingEnabled",
    "askUserQuestionTimeout",
    "attribution",
    "autoCompactEnabled",
    "autoCompactWindow",
    "autoContinueAtUsageLimit",
    "autoMemoryEnabled",
    "autoMode",
    "autoScrollEnabled",
    "autoUpdatesChannel",
    "availableModels",
    "awaySummaryEnabled",
    "bashEditDiffEnabled",
    "bashOutputMaxChars",
    "claudeMd",
    "claudeMdExcludes",
    "cleanupPeriodDays",
    "defaultShell",
    "disableAllHooks",
    "disableArtifact",
    "disableAutoMode",
    "disableBundledSkills",
    "disableClaudeAiConnectors",
    "disableRemoteControl",
    "disableSkillShellExecution",
    "disableWorkflows",
    "disabledMcpjsonServers",
    "editorMode",
    "effortLevel",
    "emojiCompletionEnabled",
    "enableAllProjectMcpServers",
    "enableArtifact",
    "enableWorkflows",
    "enabledMcpjsonServers",
    "enabledPlugins",
    "env",
    "extraKnownMarketplaces",
    "fallbackModel",
    "fastMode",
    "fastModePerSessionOptIn",
    "feedbackSurveyRate",
    "fileCheckpointingEnabled",
    "fileSuggestion",
    "footerLinksRegexes",
    "hooks",
    "httpHookAllowedEnvVars",
    "idleCompaction",
    "includeCoAuthoredBy",
    "includeGitInstructions",
    "inputNeededNotifEnabled",
    "keybindingFlavor",
    "language",
    "maxEffortLevel",
    "maxProseWidth",
    "model",
    "modelSettings",
    "outputStyle",
    "permissions",
    "plansDirectory",
    "precomputeCompactionEnabled",
    "preferredNotifChannel",
    "prefersReducedMotion",
    "promptSuggestionEnabled",
    "prUrlTemplate",
    "respectGitignore",
    "respondToBashCommands",
    "sandbox",
    "showClearContextOnPlanAccept",
    "showThinkingSummaries",
    "showTurnDuration",
    "skillListingBudgetFraction",
    "skillListingMaxDescChars",
    "skillOverrides",
    "spellcheck",
    "spinnerTipsEnabled",
    "spinnerTipsOverride",
    "spinnerVerbs",
    "statusLine",
    "subagentStatusLine",
    "switchModelsOnFlag",
    "syntaxHighlightingDisabled",
    "taskOutputMaxChars",
    "teammateMode",
    "terminalProgressBarEnabled",
    "terminalTitleFromRename",
    "theme",
    "timeFormat",
    "timeZone",
    "tui",
    "ultracode",
    "useAutoModeDuringPlan",
    "verbose",
    "viewMode",
    "vimInsertModeRemaps",
    "voice",
    "voiceEnabled",
    "wheelScrollAccelerationEnabled",
    "workflowKeywordTriggerEnabled",
    "workflowSizeGuideline",
    "worktree",
];

/// Des clés, des comptes ou la façon de les obtenir : retirés, et dits comme tels.
const CREDENTIAL_KEYS: &[&str] = &[
    "apiKeyHelper",
    "awsAuthRefresh",
    "awsCredentialExport",
    "gcpAuthRefresh",
    "customHeadersHelper",
    "otelHeadersHelper",
    "policyHelper",
    "processWrapper",
    "pluginConfigs",
    "mcpServers",
    "managedMcpServers",
    "sshConfigs",
    "sshHostCommands",
    "sshHostAllowlist",
    "forceLoginMethod",
    "forceLoginOrgUUID",
    "forceLoginGatewayUrl",
    "enforceAnthropicSignIn",
    "allowedAdminConsoleOrgUUIDs",
    "inferenceIdpOidc",
];

#[derive(Subcommand, Debug)]
pub enum SettingsCmd {
    /// Reprend réglages, consignes, compétences et extensions d'un compte dans un autre.
    Copy(CopyArgs),
}

#[derive(Args, Debug)]
pub struct CopyArgs {
    /// Compte d'origine, ou « ordinateur » (avec `--machine`).
    pub from: String,
    /// Compte d'arrivée.
    pub to: String,
    /// Autorise « ordinateur » comme origine (poste de la personne seulement).
    #[arg(long)]
    pub machine: bool,
    /// Code rendu par l'appel précédent : la personne a dit oui.
    #[arg(long, value_name = "CODE")]
    pub accord: Option<String>,
}

enum Content {
    /// Copie telle quelle, relue au moment d'écrire : l'empreinte doit n'avoir pas changé.
    File(PathBuf),
    /// Réécrit (réglages filtrés ou fusionnés).
    Bytes(Vec<u8>),
}

struct Item {
    rel: PathBuf,
    content: Content,
    len: u64,
    sha: [u8; 32],
    /// Empreinte de ce qui sera remplacé.
    old: Option<[u8; 32]>,
    #[cfg_attr(not(unix), allow(dead_code))]
    mode: Option<u32>,
}

#[derive(Default)]
struct Plan {
    items: Vec<Item>,
    pending: Vec<(PathBuf, fs::Metadata)>,
    linked_skills: usize,
    same: usize,
    removed: Vec<String>,
    accounts_only: Vec<String>,
    unknown: Vec<String>,
    refused: Vec<String>,
    links: Vec<String>,
    notes: Vec<String>,
    runs: Vec<String>,
}

struct Ctx<'a> {
    from: PathBuf,
    /// Les écritures possibles du dossier d'origine, pour les chemins notés par les extensions.
    from_names: Vec<String>,
    to: &'a ProfileDir,
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn show(rel: &Path) -> String {
    assainir(&rel.to_string_lossy().replace('\\', "/"), 160)
}

fn name_of(s: &str) -> String {
    assainir(s, 80)
}

// ------------------------------------------------------------- réglages JSON

/// Ne désigne que des variables (`$X`, `Bearer ${X}`) : la clé n'est pas écrite ici.
fn only_variables(s: &str) -> bool {
    if !s.contains('$') || secrets::in_setting(s) {
        return false;
    }
    let mut rest = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            rest.push(c);
            continue;
        }
        if chars.next_if_eq(&'{').is_some() {
            if !chars.by_ref().any(|c| c == '}') {
                return false;
            }
        } else {
            while chars
                .next_if(|c| c.is_ascii_alphanumeric() || *c == '_')
                .is_some()
            {}
        }
    }
    matches!(
        rest.trim().to_ascii_lowercase().as_str(),
        "" | "bearer" | "basic" | "token"
    )
}

/// Une valeur d'`env` ou d'en-tête qu'on peut reprendre : un interrupteur, un petit nombre,
/// ou le seul nom d'une variable. Tout le reste peut être une clé.
fn harmless(v: &Value) -> bool {
    match v {
        Value::Bool(_) | Value::Null => true,
        Value::Number(n) => n.to_string().len() <= 9,
        Value::String(s) => {
            matches!(s.as_str(), "" | "true" | "false")
                || (s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()))
                || only_variables(s)
        }
        _ => false,
    }
}

/// Une valeur écrite en toutes lettres sous un nom qui annonce une clé.
fn written_secret(name: &str, v: &Value) -> bool {
    secrets::secret_name(name)
        && match v {
            Value::String(s) => s.len() >= 4 && !only_variables(s),
            Value::Array(a) => a.iter().any(Value::is_string),
            _ => false,
        }
}

/// Retire de `v` tout ce qui porte une clé. `removed` reçoit le NOM de chaque champ, jamais sa
/// valeur. Rend `true` si la clé est dans une chaîne que seul le niveau au-dessus peut retirer :
/// on enlève alors l'entrée de liste la plus proche, sinon le réglage entier.
fn scrub(v: &mut Value, path: &str, strict: bool, removed: &mut Vec<String>) -> bool {
    let found = |s: &str| {
        if strict {
            secrets::in_setting(s)
        } else {
            secrets::in_text(s)
        }
    };
    match v {
        Value::String(s) => found(s),
        Value::Array(list) => {
            let mut drop = vec![false; list.len()];
            // `["--api-key", "…"]` : la valeur n'a rien d'une clé, c'est ce qui la précède. Les
            // deux partent : un drapeau resté seul avalerait l'argument suivant.
            for i in 1..list.len() {
                let flag = matches!(&list[i - 1], Value::String(s)
                    if s.starts_with('-') && !s.contains('=') && secrets::secret_name(s));
                if flag && matches!(&list[i], Value::String(s) if !only_variables(s)) {
                    drop[i - 1] = true;
                    drop[i] = true;
                    removed.push(format!("{path}[{i}]"));
                }
            }
            for (i, item) in list.iter_mut().enumerate() {
                let at = format!("{path}[{i}]");
                if !drop[i] && scrub(item, &at, strict, removed) {
                    removed.push(at);
                    drop[i] = true;
                }
            }
            let mut i = 0;
            list.retain(|_| {
                i += 1;
                !drop[i - 1]
            });
            false
        }
        Value::Object(map) => {
            let mut tainted = false;
            let names: Vec<String> = map.keys().cloned().collect();
            for k in names {
                let at = if path.is_empty() {
                    name_of(&k)
                } else {
                    format!("{path}.{}", name_of(&k))
                };
                let Some(child) = map.get_mut(&k) else {
                    continue;
                };
                if matches!(k.as_str(), "env" | "headers") {
                    if let Value::Object(entries) = child {
                        entries.retain(|n, val| {
                            let ok =
                                harmless(val) && !written_secret(n, val) && !secrets::in_text(n);
                            if !ok {
                                removed.push(format!("{at}.{}", name_of(n)));
                            }
                            ok
                        });
                        continue;
                    }
                }
                // Clé reconnue par le nom du champ seulement : une chaîne qui se trahit elle-même
                // remonte, pour emporter l'entrée entière et non sa seule commande.
                let by_name = child.as_str().is_some_and(|s| {
                    !found(s) && !only_variables(s) && secrets::in_text(&format!("{k}: {s}"))
                });
                if written_secret(&k, child) || secrets::in_text(&k) || by_name {
                    map.remove(&k);
                    removed.push(if secrets::in_text(&k) {
                        format!("{path} (un champ dont le nom est une clé)")
                    } else {
                        at
                    });
                    continue;
                }
                if scrub(child, &at, strict, removed) {
                    // Une place de marché à clé ne fait pas perdre les autres.
                    if path.is_empty() || path == "extraKnownMarketplaces" {
                        map.remove(&k);
                        removed.push(at);
                    } else {
                        tainted = true;
                    }
                }
            }
            tainted
        }
        _ => false,
    }
}

fn to_json(v: &Value) -> Result<Vec<u8>> {
    let mut s = serde_json::to_string_pretty(v)
        .map_err(|e| CcpError::Internal(format!("sérialisation des réglages : {e}")))?;
    s.push('\n');
    Ok(s.into_bytes())
}

/// Ne jamais confondre une erreur de lecture et un fichier absent.
pub(crate) fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(fs::read(path)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(_) => Err(CcpError::Internal(
            "fichier attendu, lien ou dossier trouvé".into(),
        )),
        Err(e) => Err(e.into()),
    }
}

fn destination(dir: &Path, rel: &Path) -> Result<Option<Vec<u8>>> {
    if !writable(dir, rel) {
        return Err(CcpError::Internal(format!(
            "{} : lien ou obstacle à l'arrivée",
            show(rel)
        )));
    }
    read_optional(&dir.join(rel))
        .map_err(|e| CcpError::Internal(format!("{} illisible à l'arrivée : {e}", show(rel))))
}

pub(crate) fn edit_guard(p: &ProfileDir) -> Result<lock::SessionGuard> {
    let guard = match lock::try_acquire(p) {
        Acquire::Got(g) => g,
        Acquire::Busy => {
            return Err(CcpError::SessionBusy(format!(
                "« {} » est occupé, ferme ses fenêtres puis recommence",
                p.name
            )))
        }
        Acquire::Unsupported(why) => {
            return Err(CcpError::Internal(format!("{why} : écriture refusée")))
        }
    };
    recover(p)?;
    Ok(guard)
}

/// Entrée par entrée pour les listes nommées, le reste est remplacé par l'origine.
fn merge(
    mut old: Map<String, Value>,
    new: Map<String, Value>,
    deep: &[&str],
) -> Map<String, Value> {
    for (k, v) in new {
        match (old.get_mut(&k), v) {
            (Some(Value::Object(a)), Value::Object(b)) if deep.contains(&k.as_str()) => a.extend(b),
            (_, v) => {
                old.insert(k, v);
            }
        }
    }
    old
}

/// Les extensions notent des chemins complets : ils doivent désigner le compte d'arrivée.
fn retarget(v: &mut Value, ctx: &Ctx) {
    match v {
        Value::String(s) => {
            let norm = s.replace('\\', "/");
            for name in &ctx.from_names {
                if let Some(rest) = norm.strip_prefix(name.as_str()) {
                    if rest.is_empty() || rest.starts_with('/') {
                        let sep = if ctx.to.cfg.contains('\\') { "\\" } else { "/" };
                        *s = format!("{}{}", ctx.to.cfg, rest.replace('/', sep));
                        return;
                    }
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| retarget(x, ctx)),
        Value::Object(m) => m.values_mut().for_each(|x| retarget(x, ctx)),
        _ => {}
    }
}

/// Les commandes que ces réglages feront tourner, montrées avant l'accord. Elles ont passé le
/// filtre des clés.
fn commands_of(settings: &Map<String, Value>, runs: &mut Vec<String>) {
    fn collect(v: &Value, label: &str, runs: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for k in ["command", "url", "prompt"] {
                    if let Some(c) = m.get(k).and_then(Value::as_str) {
                        runs.push(format!("{label} : {}", assainir(c, 100)));
                    }
                }
                m.values().for_each(|x| collect(x, label, runs));
            }
            Value::Array(a) => a.iter().for_each(|x| collect(x, label, runs)),
            _ => {}
        }
    }
    if let Some(Value::Object(hooks)) = settings.get("hooks") {
        for (event, v) in hooks {
            collect(v, &format!("crochet {}", name_of(event)), runs);
        }
    }
    for key in ["statusLine", "subagentStatusLine", "fileSuggestion"] {
        if let Some(v) = settings.get(key) {
            collect(v, key, runs);
        }
    }
    if let Some(p) = settings.get("permissions") {
        let n = p.get("allow").and_then(Value::as_array).map_or(0, Vec::len);
        if n > 0 {
            runs.push(format!(
                "{n} commande(s) ou outil(s) autorisés sans demander"
            ));
        }
        if let Some(m) = p.get("defaultMode").and_then(Value::as_str) {
            runs.push(format!("mode d'autorisation : {}", assainir(m, 30)));
        }
    }
    if settings.get("enableAllProjectMcpServers") == Some(&Value::Bool(true)) {
        runs.push("tous les serveurs MCP des projets, sans demander".into());
    }
}

// ------------------------------------------------------------------- fichiers

/// Le nom seul dit que le fichier garde des clés : on ne l'ouvre même pas.
fn secret_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let stem = n.split('.').next().unwrap_or_default();
    n == ".env"
        || n.starts_with(".env.")
        || n.ends_with(".env")
        || n == ".envrc"
        || matches!(
            stem,
            "credentials" | "secrets" | "id_rsa" | "id_dsa" | "id_ecdsa" | "id_ed25519"
        )
        || matches!(
            n.as_str(),
            ".credentials.json"
                | ".claude.json"
                | ".netrc"
                | "_netrc"
                | ".npmrc"
                | ".pypirc"
                | ".git-credentials"
                | ".htpasswd"
                | "token"
                | "tokens.json"
                | "auth.json"
                | "settings.local.json"
        )
        || [
            ".pem",
            ".key",
            ".p12",
            ".pfx",
            ".ppk",
            ".jks",
            ".keystore",
            ".token",
        ]
        .iter()
        .any(|e| n.ends_with(e))
}

/// Ce qu'on ne sait pas relire.
fn opaque_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        ".db", ".sqlite", ".sqlite3", ".zip", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".7z", ".rar",
    ]
    .iter()
    .any(|e| n.ends_with(e))
}

#[cfg(unix)]
fn mode_of(meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode() & 0o777 | 0o600)
}

#[cfg(not(unix))]
fn mode_of(_: &fs::Metadata) -> Option<u32> {
    None
}

/// Rien ne s'écrit à travers un lien du compte d'arrivée : il mènerait ailleurs, peut-être à
/// l'origine ou à `~/.claude`.
fn writable(dest: &Path, rel: &Path) -> bool {
    let mut p = dest.to_path_buf();
    let parts: Vec<_> = rel.components().collect();
    for (i, c) in parts.iter().enumerate() {
        p.push(c);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => return false,
            Ok(m) if i + 1 < parts.len() && !m.is_dir() => return false,
            Ok(m) if i + 1 == parts.len() && !m.is_file() => return false,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        }
    }
    true
}

impl Plan {
    fn put_bytes(&mut self, rel: PathBuf, bytes: Vec<u8>, old: Option<[u8; 32]>) {
        let sha = digest(&bytes);
        if old == Some(sha) {
            self.same += 1;
            return;
        }
        self.items.push(Item {
            rel,
            len: bytes.len() as u64,
            content: Content::Bytes(bytes),
            sha,
            old,
            mode: None,
        });
    }

    /// Une seule lecture fournit les valeurs fusionnées ET l'empreinte soumise à accord.
    fn merge_object(
        &mut self,
        ctx: &Ctx,
        rel: PathBuf,
        mut src: Map<String, Value>,
        deep: &[&str],
    ) -> Result<()> {
        let bytes = destination(&ctx.to.dir, &rel)?;
        let old = match &bytes {
            None => Map::new(),
            Some(b) => serde_json::from_slice::<Map<String, Value>>(b).map_err(|_| {
                CcpError::Internal(format!(
                    "{} illisible à l'arrivée, rien n'est remplacé",
                    show(&rel)
                ))
            })?,
        };
        if rel == Path::new("settings.json") {
            // Une barre locale conserve son chemin et sa sauvegarde. Une commande
            // personnelle reste transférable vers un compte sans barre.
            if old.contains_key("statusLine")
                || src
                    .get("statusLine")
                    .and_then(|v| v.get("command"))
                    .and_then(Value::as_str)
                    .is_some_and(|c| crate::bar::local_bar(&ctx.from, c))
            {
                src.remove("statusLine");
            }
            commands_of(&src, &mut self.runs);
        }
        let merged = merge(old.clone(), src, deep);
        if merged == old {
            self.same += 1;
        } else {
            self.put_bytes(
                rel,
                to_json(&Value::Object(merged))?,
                bytes.as_deref().map(digest),
            );
        }
        Ok(())
    }

    /// Un fichier d'une compétence ou d'une extension.
    fn file(&mut self, ctx: &Ctx, rel: PathBuf, meta: &fs::Metadata) -> Result<()> {
        let name = rel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if secret_file(&name) {
            self.refused
                .push(format!("{} (fichier de clés)", show(&rel)));
            return Ok(());
        }
        if opaque_file(&name) || meta.len() > MAX_FILE {
            self.refused
                .push(format!("{} (impossible à relire)", show(&rel)));
            return Ok(());
        }
        let src = ctx.from.join(&rel);
        let Ok(bytes) = fs::read(&src) else {
            self.refused.push(format!("{} (illisible)", show(&rel)));
            return Ok(());
        };
        let old = destination(&ctx.to.dir, &rel)?.as_deref().map(digest);
        let sha = digest(&bytes);
        // Rien ne va être écrit : aucune clé ne peut passer par cette voie.
        if old == Some(sha) {
            self.same += 1;
            return Ok(());
        }
        if name.to_ascii_lowercase().ends_with(".json") {
            if let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) {
                let mut removed = Vec::new();
                let tainted = scrub(&mut v, "", false, &mut removed);
                if !tainted && !removed.is_empty() {
                    self.removed
                        .extend(removed.iter().map(|r| format!("{} {r}", show(&rel))));
                    match to_json(&v) {
                        Ok(out) if !secrets::in_bytes(&out) => self.put_bytes(rel, out, old),
                        _ => self
                            .refused
                            .push(format!("{} (contient une clé)", show(&rel))),
                    }
                    return Ok(());
                }
                if tainted {
                    self.refused
                        .push(format!("{} (contient une clé)", show(&rel)));
                    return Ok(());
                }
            }
        }
        if secrets::in_bytes(&bytes) {
            self.refused
                .push(format!("{} (contient une clé)", show(&rel)));
            return Ok(());
        }
        self.items.push(Item {
            rel,
            len: bytes.len() as u64,
            content: Content::File(src),
            sha,
            old,
            mode: mode_of(meta),
        });
        Ok(())
    }

    fn walk(&mut self, ctx: &Ctx, rel: &Path, plugins: bool, depth: usize) {
        let path = ctx.from.join(rel);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return;
        };
        if meta.file_type().is_symlink() {
            if rel.parent() == Some(Path::new("skills")) {
                self.linked_skills += 1;
            } else {
                self.links.push(show(rel));
            }
        } else if meta.is_file() {
            self.pending.push((rel.to_path_buf(), meta));
        } else if meta.is_dir() {
            if depth > MAX_DEPTH {
                self.refused.push(format!("{} (trop profond)", show(rel)));
                return;
            }
            let Ok(read) = fs::read_dir(&path) else {
                self.refused.push(format!("{} (illisible)", show(rel)));
                return;
            };
            let mut names: Vec<_> = read.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
            names.sort();
            for n in names {
                let low = n.to_string_lossy().to_ascii_lowercase();
                // Dépôts (une adresse y porte parfois un jeton), dépendances et caches.
                let skipped = matches!(
                    low.as_str(),
                    ".git" | "node_modules" | ".venv" | "venv" | "__pycache__" | ".cache"
                ) || (low == "cache" && !plugins);
                if skipped {
                    if matches!(low.as_str(), "node_modules" | ".venv" | "venv") {
                        self.notes.push(format!(
                            "{} : dépendances non copiées, à réinstaller",
                            show(&rel.join(&n))
                        ));
                    }
                    continue;
                }
                if low.starts_with("._")
                    || matches!(
                        low.as_str(),
                        ".ds_store"
                            | "thumbs.db"
                            | "desktop.ini"
                            | ".trash"
                            | ".trashes"
                            | ".spotlight-v100"
                            | ".fseventsd"
                            | "$recycle.bin"
                            | "__macosx"
                    )
                {
                    continue;
                }
                self.walk(ctx, &rel.join(&n), plugins, depth + 1);
            }
        }
    }

    fn settings(&mut self, ctx: &Ctx) -> Result<()> {
        let rel = PathBuf::from("settings.json");
        let Ok(meta) = fs::symlink_metadata(ctx.from.join(&rel)) else {
            return Ok(());
        };
        if meta.file_type().is_symlink() {
            self.links.push(show(&rel));
            return Ok(());
        }
        let parsed = fs::read(ctx.from.join(&rel))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let Some(Value::Object(mut src)) = parsed else {
            self.refused
                .push("settings.json (illisible : impossible d'en retirer les clés)".into());
            return Ok(());
        };
        let names: Vec<String> = src.keys().cloned().collect();
        for k in names {
            if !KEPT.contains(&k.as_str()) {
                src.remove(&k);
                if CREDENTIAL_KEYS.contains(&k.as_str()) {
                    self.accounts_only.push(name_of(&k));
                } else {
                    self.unknown.push(name_of(&k));
                }
            }
        }
        let mut v = Value::Object(src);
        let mut removed = Vec::new();
        scrub(&mut v, "", true, &mut removed);
        self.removed
            .extend(removed.iter().map(|r| format!("settings.json {r}")));
        let Value::Object(mut src) = v else {
            return Ok(());
        };
        if matches!(src.get("env"), Some(Value::Object(e)) if e.is_empty()) {
            src.remove("env");
        }
        if src.is_empty() {
            return Ok(());
        }
        self.merge_object(
            ctx,
            rel,
            src,
            &["env", "enabledPlugins", "extraKnownMarketplaces"],
        )
    }

    /// `installed_plugins.json` et `known_marketplaces.json` : filtrés, déplacés, fusionnés.
    fn plugin_list(&mut self, ctx: &Ctx, name: &str) -> Result<()> {
        let rel = Path::new("plugins").join(name);
        let Ok(meta) = fs::symlink_metadata(ctx.from.join(&rel)) else {
            return Ok(());
        };
        if meta.file_type().is_symlink() {
            self.links.push(show(&rel));
            return Ok(());
        }
        let parsed = fs::read(ctx.from.join(&rel))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let Some(mut v @ Value::Object(_)) = parsed else {
            self.refused.push(format!("{} (illisible)", show(&rel)));
            return Ok(());
        };
        let mut removed = Vec::new();
        scrub(&mut v, "", false, &mut removed);
        self.removed
            .extend(removed.iter().map(|r| format!("{} {r}", show(&rel))));
        retarget(&mut v, ctx);
        let Value::Object(src) = v else {
            return Ok(());
        };
        self.merge_object(ctx, rel, src, &["plugins"])
    }

    /// L'ordre du parcours fixe le résumé et le code, quel que soit
    /// l'ordre de fin des lectures. Les gros fichiers restent dans les lecteurs.
    fn scan(&mut self, ctx: &Ctx, start: Instant) -> Result<()> {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        };
        let files = std::mem::take(&mut self.pending);
        let total = files.len();
        let workers = std::thread::available_parallelism()
            .map_or(2, usize::from)
            .min(8)
            .min(total);
        let next = AtomicUsize::new(0);
        let mut results = Vec::with_capacity(total);
        let terminal = io::stderr().is_terminal();
        std::thread::scope(|scope| -> Result<()> {
            let (tx, rx) = mpsc::channel();
            for _ in 0..workers {
                let (tx, files, next) = (tx.clone(), &files, &next);
                std::thread::Builder::new().spawn_scoped(scope, move || loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((rel, meta)) = files.get(i) else {
                        break;
                    };
                    let mut part = Plan::default();
                    let result = part.file(ctx, rel.clone(), meta).map(|()| part);
                    if tx.send((i, result)).is_err() {
                        break;
                    }
                })?;
            }
            drop(tx);
            let mut last = start;
            while results.len() < total {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(r) => results.push(r),
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(CcpError::Internal("lecture interrompue".into()))
                    }
                    Err(_) => {}
                }
                if terminal
                    && start.elapsed() >= Duration::from_secs(1)
                    && (last.elapsed() >= Duration::from_millis(100) || results.len() == total)
                {
                    eprint!("\rFichiers examinés : {} / {total}", results.len());
                    last = Instant::now();
                }
            }
            if last != start {
                eprintln!();
            }
            Ok(())
        })?;
        results.sort_unstable_by_key(|r| r.0);
        for (_, part) in results {
            let part = part?;
            self.items.extend(part.items);
            self.same += part.same;
            self.removed.extend(part.removed);
            self.refused.extend(part.refused);
        }
        Ok(())
    }

    fn code(&self, from: &str, to: &str) -> String {
        let mut h = Sha256::new();
        h.update(from.as_bytes());
        h.update([0]);
        h.update(to.as_bytes());
        for i in &self.items {
            h.update([0]);
            h.update(i.rel.to_string_lossy().as_bytes());
            h.update(i.sha);
            h.update(i.old.unwrap_or_default());
        }
        h.finalize()[..12]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

fn build(ctx: &Ctx) -> Result<Plan> {
    let start = Instant::now();
    let mut plan = Plan::default();
    plan.settings(ctx)?;
    for top in FILES.iter().chain(DIRS) {
        plan.walk(ctx, Path::new(top), false, 0);
    }
    // Un `plugins` qui est un lien : rien dessous n'est lu.
    match fs::symlink_metadata(ctx.from.join("plugins")) {
        Ok(m) if m.file_type().is_symlink() => plan.links.push("plugins".into()),
        Ok(m) if m.is_dir() => {
            for f in PLUGIN_FILES {
                plan.plugin_list(ctx, f)?;
            }
            for d in PLUGIN_DIRS {
                plan.walk(ctx, &Path::new("plugins").join(d), true, 0);
            }
        }
        _ => {}
    }
    plan.scan(ctx, start)?;
    Ok(plan)
}

// ------------------------------------------------------------------ affichage

fn some(list: &[String]) -> String {
    let mut s = list.iter().take(12).cloned().collect::<Vec<_>>().join(", ");
    if list.len() > 12 {
        s.push_str(&format!(" … et {} autres", list.len() - 12));
    }
    s
}

/// Les éléments d'un dossier touché (une compétence, un agent), sans doublon.
fn elements(plan: &Plan, top: &str) -> Vec<String> {
    let mut v: Vec<String> = plan
        .items
        .iter()
        .filter_map(|i| {
            let mut c = i.rel.strip_prefix(top).ok()?.components();
            Some(name_of(&c.next()?.as_os_str().to_string_lossy()))
        })
        .collect();
    v.dedup();
    v
}

fn describe(plan: &Plan, from: &str, to: &str) {
    eprintln!("Réglages de « {from} » vers « {to} » :");
    for (top, label) in [
        ("skills", "compétences"),
        ("agents", "agents"),
        ("commands", "commandes"),
        ("output-styles", "styles de réponse"),
        ("rules", "règles"),
        ("themes", "thèmes"),
    ] {
        let v = elements(plan, top);
        if !v.is_empty() {
            eprintln!("  {label} ({}) : {}", v.len(), some(&v));
        }
    }
    for f in ["settings.json", "CLAUDE.md", "keybindings.json"] {
        if plan.items.iter().any(|i| i.rel == Path::new(f)) {
            eprintln!("  {f}");
        }
    }
    let ext = plan
        .items
        .iter()
        .filter(|i| i.rel.starts_with("plugins"))
        .count();
    if ext > 0 {
        eprintln!("  extensions : {ext} fichier(s)");
    }
    if plan.items.is_empty() {
        eprintln!("  rien à copier");
    }
    if plan.same > 0 {
        eprintln!("Déjà identiques : {}", plan.same);
    }
    let replaced: Vec<String> = plan
        .items
        .iter()
        .filter(|i| i.old.is_some())
        .map(|i| show(&i.rel))
        .collect();
    if !replaced.is_empty() {
        eprintln!(
            "Déjà là chez « {to} », remplacés (l'ancien est gardé dans {BACKUP_DIR}) : {}",
            some(&replaced)
        );
    }
    eprintln!("Jamais copiés : connexions, conversations, historique, caches.");
    for (title, list) in [
        ("Clés retirées de la copie", &plan.removed),
        (
            "Liés au compte ou à une clé, non repris",
            &plan.accounts_only,
        ),
        (
            "Réglages que Baluchon ne connaît pas, non repris",
            &plan.unknown,
        ),
        ("Fichiers écartés", &plan.refused),
        ("Liens non suivis", &plan.links),
    ] {
        if !list.is_empty() {
            eprintln!("{title} : {}", some(list));
        }
    }
    match plan.linked_skills {
        0 => {}
        1 => eprintln!("Une compétence est un lien. Elle n’est pas reprise."),
        n => eprintln!("{n} compétences sont des liens. Elles ne sont pas reprises."),
    }
    for n in plan.notes.iter().take(8) {
        eprintln!("{n}");
    }
    let tools = plan.items.iter().any(|i| {
        ["skills", "commands", "agents", "plugins"]
            .iter()
            .any(|t| i.rel.starts_with(t))
    });
    if !plan.items.is_empty() && (!plan.runs.is_empty() || tools) {
        eprintln!("Attention, ceci s'exécutera sous le compte « {to} » :");
        for r in plan.runs.iter().take(20) {
            eprintln!("  {r}");
        }
        if plan.runs.len() > 20 {
            eprintln!("  … et {} autres", plan.runs.len() - 20);
        }
        if tools {
            eprintln!("  compétences, commandes et extensions peuvent lancer des programmes");
        }
    }
}

// --------------------------------------------------------------------- écriture

pub fn run(env: &Env, root: &Root, cmd: SettingsCmd) -> Result<i32> {
    let SettingsCmd::Copy(a) = cmd;
    let accounts = folder::accounts(root);
    let unknown = || {
        CcpError::Usage(format!(
            "compte inconnu. Comptes disponibles : {}",
            accounts.join(", ")
        ))
    };
    if !accounts.contains(&a.to) {
        return Err(unknown());
    }
    let to = root.profile(&Profile::parse(&a.to)?);
    let from = if accounts.contains(&a.from) {
        let source = root.profile(&Profile::parse(&a.from)?);
        if transaction::pending(&source)? {
            // Ne pas propager le contenu intermédiaire d'une copie précédente.
            let _guard = edit_guard(&source)?;
        }
        source.dir
    } else if a.from == MACHINE {
        let guest = crate::remote::conf::local_hostname()
            .map(|h| crate::remote::conf::read_trust(root, &h) == crate::remote::conf::Trust::Guest)
            .unwrap_or(false);
        if !a.machine || guest {
            return Err(CcpError::Usage(
                "les réglages de cet ordinateur ne se reprennent que sur un poste déclaré à toi"
                    .into(),
            ));
        }
        env.home.join(".claude")
    } else {
        return Err(unknown());
    };
    if !from.is_dir() {
        return Err(CcpError::NotFound(format!(
            "aucun réglage dans « {} »",
            a.from
        )));
    }
    let real = |p: &Path| fs::canonicalize(p).ok();
    if a.from == a.to || (real(&from).is_some() && real(&from) == real(&to.dir)) {
        return Err(CcpError::Usage(
            "le compte d'origine et celui d'arrivée sont les mêmes".into(),
        ));
    }
    let busy = || {
        CcpError::SessionBusy(format!(
            "« {} » est ouvert dans une fenêtre : ferme-la, puis recommence",
            a.to
        ))
    };
    if lock::state(&to) != LockState::Free {
        return Err(busy());
    }
    let mut names = vec![folder::plain_path(&from.to_string_lossy()).replace('\\', "/")];
    if let Some(c) = real(&from) {
        names.push(folder::plain_path(&c.to_string_lossy()).replace('\\', "/"));
    }
    let ctx = Ctx {
        from,
        from_names: names,
        to: &to,
    };
    // Même un aperçu doit d'abord restaurer une installation interrompue.
    let _guard = if a.accord.is_some() || transaction::pending(&to)? {
        Some(edit_guard(&to)?)
    } else {
        None
    };
    let Some(accord) = &a.accord else {
        let plan = build(&ctx)?;
        describe(&plan, &a.from, &a.to);
        if plan.items.is_empty() {
            crate::cli::out("action\trien\n")?;
        } else {
            crate::cli::out(&format!(
                "action\tdemander\naccord\t{}\n",
                plan.code(&a.from, &a.to)
            ))?;
        }
        return Ok(0);
    };
    let plan = build(&ctx)?;
    if &plan.code(&a.from, &a.to) != accord {
        return Err(CcpError::Usage(
            "les réglages ont changé depuis la question : relance la commande".into(),
        ));
    }
    let n = apply(&plan, &to)?;
    eprintln!("Réglages copiés dans « {} » : {n} fichier(s).", a.to);
    crate::cli::out("action\tfait\n")?;
    Ok(0)
}
