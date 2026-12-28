#!/usr/bin/env bash
# ============================================================
#  BALUCHON — lanceur portable pour Claude Code : wizard (macOS / Linux / Windows via Git-bash)
#  Couleur d'accent : orange (#D84D2B).
#
#  Ce fichier n'est QUE l'interface (gum). Les comptes (statut réel, forfait,
#  quota, renouvellement, Trousseau macOS, lancement verrouillé) sont tenus par
#  le noyau Rust baluchon-core. Sans noyau, le wizard reste utilisable en mode
#  dégradé : liste des comptes + lancement direct.
# ============================================================
set -uo pipefail
BALUCHON_VERSION=3.3.1
# Désigne CETTE fenêtre auprès du noyau, qui compte celles ouvertes sur un compte (voir lock.rs).
export BALUCHON_FENETRE=$$
# Un mot à l'écran avant les vérifications (claude.cmd l'a déjà dit sous Windows).
[ "$#" -gt 0 ] || [ -n "${CC_OUVERTURE_DITE:-}" ] || printf '\n  Ouverture du menu, un instant…\n'
unset CC_OUVERTURE_DITE
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib/common.sh
. "$ROOT/lib/common.sh"
cc_detect_platform
sub() { ( trap - INT; "$@" ); }

ORANGE="#D84D2B"; DG="244"; OK="42"; ERRC="203"; WARNC="214"
aD=$'\033[2m'; aR=$'\033[0m'; aO=$'\033[38;2;216;77;43m'; aB=$'\033[1m'

# gum n'a pas de traduction : ses aides (« toggle • enter submit ») sont coupées, et l'aide est dite en français
# au-dessus des listes et des questions (sur la sortie d'erreur : la sortie standard porte le choix).
export GUM_CHOOSE_SHOW_HELP=false GUM_CONFIRM_SHOW_HELP=false GUM_INPUT_SHOW_HELP=false
gum() {
  local aide=""
  case "${1:-}" in
    choose) case " $* " in *" --no-limit "*) aide="↑↓ se déplacer · Espace cocher · Entrée valider" ;; *) aide="↑↓ choisir · Entrée valider" ;; esac ;;
    confirm) aide="←→ choisir · Entrée valider" ;;
  esac
  [ -z "$aide" ] || printf '  %s%s%s\n' "$aD" "$aide" "$aR" >&2
  "$GUMBIN" "$@"
}

cols()        { local c; c=$(tput cols 2>/dev/null || echo "${COLUMNS:-80}"); case "$c" in ''|*[!0-9]*) c=80;; esac; echo "$c"; }
free_space()  { df -h "$ROOT" 2>/dev/null | awk 'NR==2{print $4}'; }
os_label()    { case "$CC_OS" in darwin) echo macOS;; linux) echo Linux;; win32) echo Windows;; *) echo "$CC_OS";; esac; }
ver_str()     { tr -d ' \r\n' < "$ROOT/VERSION" 2>/dev/null || echo '?'; }
# La version de BALUCHON (01/12 : « C'est normal que je voie toujours le même numéro ? ») : le tag
# de la release signée que l'installation a notée (.baluchon-release, écrit après vérification de la signature).
baluchon_ver() { sed -n 's/^tag v\{0,1\}\([0-9][0-9A-Za-z.+-]*\)\r\{0,1\}$/\1/p' "$ROOT/.baluchon-release" 2>/dev/null | head -n 1; }
# L'édition posée, lue dans le manifeste de la génération COURANTE de la couche (même règle que core/src/layer.rs :
# overlay/CURRENT = « gen/<nom> », nom sans séparateur ; sans pointeur, la couche est à plat sous overlay/) : la partie
# après « + » de sa version, « 3.1.4+ext.2 » → « ext 2 ». Rien si pas de couche ou forme inattendue.
couche_ver() {
  local o="$ROOT/overlay" g="" v
  if [ -e "$o/CURRENT" ]; then
    [ -f "$o/CURRENT" ] && [ ! -L "$o/CURRENT" ] || return 0
    g="$(head -n 1 "$o/CURRENT" 2>/dev/null | tr -d '\r')"
    case "$g" in gen/[A-Za-z0-9]*) g="${g#gen/}" ;; *) return 0 ;; esac
    case "$g" in *[!A-Za-z0-9._-]*) return 0 ;; esac
    o="$o/gen/$g"
  fi
  v="$(sed -n 's/^version[[:space:]]*=[[:space:]]*//p' "$o/LAYER" 2>/dev/null | head -n 1 | tr -d "\"'\r")"
  case "$v" in *+?*) v="${v#*+}" ;; *) return 0 ;; esac
  case "$v" in *[!A-Za-z0-9._-]*) return 0 ;; esac
  printf '%s' "$v" | tr '.' ' '
}
# « Baluchon 3.1.4 · ext 2 · Claude 2.1.330 » : ce qui manque est omis, jamais deviné.
versions_str() {
  local b c s=''
  b="$(baluchon_ver)"; c="$(couche_ver)"
  [ -z "$b" ] || s="Baluchon $b"
  [ -z "$c" ] || s="${s:+$s · }$c"
  printf '%s' "${s:+$s · }Claude $(ver_str)"
}
# Dossiers de config/ qui appartiennent au portable, jamais des comptes (même liste que
# RESERVED_PROFILE_NAMES du noyau, core/src/root.rs). `remote` = fichiers ssh de « Parler à mes
# agents » : lu comme un compte, il faisait basculer le menu et proposer un compte « 1 » vide.
reserved_name() { case "$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')" in remote) return 0;; *) return 1;; esac; }
accounts()    { local d n; for d in "$ROOT"/config/*/; do [ -d "$d" ] || continue; [ -L "${d%/}" ] && continue; n="$(basename "$d")"; case "$n" in ._*|.*) continue;; esac; reserved_name "$n" && continue; echo "$n"; done; }
# « Entrée pour revenir au menu… », VISIBLE. WHY : `gum input … >/dev/null 2>&1` envoyait aussi l'affichage de gum à
# /dev/null, et `read -p … 2>/dev/null` cache son invite (bash l'écrit sur la sortie d'erreur) : le menu attendait
# Entrée sans rien montrer (passe VM du 02/12 : l'invite n'apparaît dans aucune capture). L'invite est donc écrite à
# part. Sans terminal (essais, tâche détachée), la lecture échoue aussitôt : délai $1 (0 par défaut), puis la suite.
attendre_entree() {
  printf '  Entrée pour revenir au menu… ' >&2
  read -r _ < "${CC_TTY:-/dev/tty}" 2>/dev/null || { printf '\n' >&2; sleep "${1:-0}"; }
}
pause_key()   { printf '\n'; attendre_entree 0; }
title()       { clear 2>/dev/null || true; gum style --border rounded --border-foreground "$ORANGE" --padding "0 2" --margin "1 0 1 2" --foreground "$ORANGE" --bold "$1"; }
note()        { gum style --foreground "$DG" --margin "0 0 0 2" "$@"; }
good()        { gum style --foreground "$OK" --margin "0 0 0 2" "$@"; }
bad()         { gum style --foreground "$ERRC" --margin "0 0 0 2" "$@"; }
valid_name()  { case "$1" in ''|*[!a-zA-Z0-9_-]*) return 1;; esac; reserved_name "$1" && return 1; return 0; }

# ---------- statut des comptes ----------
# Sonde complète, bornée par le noyau (≈ 5 s), sous un spinner.
probe_all() {
  [ -n "${CORE:-}" ] || return 0
  gum spin --spinner dot --spinner.foreground "$ORANGE" --title "Vérification des comptes (statut, forfait, quota)…" -- \
    "$CORE" --root "$ROOT" accounts status --refresh --format json >/dev/null 2>&1 || true
}
# Sonde en arrière-plan des seuls comptes périmés : le prochain affichage sera à jour.
probe_background() {
  [ -n "${CORE:-}" ] || return 0
  ( trap - INT; "$CORE" --root "$ROOT" accounts status --format json >/dev/null 2>&1 & ) 2>/dev/null
}

render_accounts_fallback() {
  local n active any=0
  active="$(cc_active_profile)"
  printf '   %s%sCOMPTES%s  %s(noyau baluchon-core indisponible : statuts et quotas non affichés)%s\n' "$aB" "$aO" "$aR" "$aD" "$aR"
  while read -r n; do
    [ -n "$n" ] || continue; any=1
    if [ "$n" = "$active" ]; then printf '   %s★%s %s\n' "$aO" "$aR" "$n"; else printf '     %s\n' "$n"; fi
  done <<< "$(accounts)"
  [ "$any" = 1 ] || printf '     %s(aucun compte — Comptes › Ajouter)%s\n' "$aD" "$aR"
}

# Le signe Baluchon : deux écrans qui se recouvrent, sur leur carreau vert foncé (lisible sur fond clair comme sombre).
# Une demi-case (▀) porte deux points. Sans couleur, le même dessin au trait.
signe() {
  if [ -n "${NO_COLOR:-}" ] || [ "${TERM:-}" = dumb ]; then
    printf '%s\n' '┌────┐   ' '│  ┌─┼──┐' '└──┼─┘  │' '   └────┘'
    return 0
  fi
  local v='5;23' c='5;230' m='5;79' j='5;227' ligne bloc haut bas n p
  case "${COLORTERM:-}${WT_SESSION:+truecolor}" in
    *truecolor*|*24bit*) v='2;14;59;46'; c='2;243;240;232'; m='2;79;211;162'; j='2;255;225;74' ;;
  esac
  # Chaque bloc : couleur du haut, couleur du bas, largeur.
  for ligne in "vv2 vc6 vv5" "vv2 cc3 cj3 vm3 vv2" "vv2 cv3 jm3 mm3 vv2" "vv5 mv6 vv2"; do
    for bloc in $ligne; do
      haut="${bloc%??}"; bas="${bloc#?}"; bas="${bas%?}"; n="${bloc#??}"
      p='▀'; [ "$haut" != "$bas" ] || p=' '   # case unie : un espace coloré, sans dépendre du dessin de la police
      eval "haut=\$$haut; bas=\$$bas"
      printf '\033[38;%s;48;%sm' "$haut" "$bas"
      while [ "$n" -gt 0 ]; do printf '%s' "$p"; n=$((n-1)); done
    done
    printf '\033[0m\n'
  done
}

render() {
  clear 2>/dev/null || true
  local c pw status stable banner=""
  c="$(cols)"; pw=$((c-6)); [ "$pw" -gt 76 ] && pw=76; [ "$pw" -lt 24 ] && pw=24
  # Deux lignes : les versions (Baluchon, édition, Claude), puis la machine. Étroit : la version de Baluchon seule.
  if [ "$c" -ge 54 ]; then status="$(versions_str)"$'\n'"$(os_label) · $(free_space) libres · autorisations : $(mode_lire)"
  else status="$(baluchon_ver)"; status="${status:+v$status · }autorisations : $(mode_lire)"; fi
  stable="$(cc_claude_stable_cached 2>/dev/null)"
  if [ -n "$stable" ] && [ "$stable" != "$(ver_str)" ]; then banner="⬆ Claude $stable disponible — menu « Mettre à jour »"; fi
  # Une couche posée mais inutilisable est dite à chaque écran, jamais seulement dans le journal.
  if [ -n "${CC_LAYER_NOTE:-}" ]; then banner="${CC_LAYER_NOTE}${banner:+$'\n'$banner}"; fi
  # Les couleurs du texte sont écrites ici, pas par gum : chaque lancement de gum se sent sous Windows.
  local texte ligne
  texte="$aB${aO}BALUCHON$aR"
  while IFS= read -r ligne; do texte="$texte"$'\n'"$aD$ligne$aR"; done <<< "$status"
  if [ -n "$banner" ]; then
    while IFS= read -r ligne; do texte="$texte"$'\n\033[38;5;'"${WARNC}m$ligne$aR"; done <<< "$banner"
  fi
  # Étroit : le nom seul, le signe mangerait la place des versions.
  if [ "$c" -ge 78 ]; then
    # Une note de couche peut être longue : bornée, sinon elle repasserait sous le signe et le casserait
    # (20 = le signe, son écart et les marges du cadre). Les autres lignes tiennent toujours.
    [ -z "${CC_LAYER_NOTE:-}" ] || texte="$(gum style --width $((pw-20)) "$texte")"
    texte="$(gum join --horizontal --align center "$(signe)" "   " "$texte")"
  fi
  gum style --width "$pw" --border rounded --border-foreground "$ORANGE" --padding "0 2" --margin "1 0 1 2" "$texte"
  if [ -n "${CORE:-}" ] && [ -n "$(accounts)" ]; then
    "$CORE" --root "$ROOT" accounts status --offline --format table --width "$c" 2>/dev/null | sed 's/^/ /' || render_accounts_fallback
  elif [ -n "${CORE:-}" ]; then
    render_empty
  else
    render_accounts_fallback
  fi
  echo
}

# Portable vide (1re ouverture, ou après « Tout déconnecter ») : au lieu d'une
# liste vide, on montre ce que la machine connaît déjà et l'action à faire.
# MACHINE_MISSING est mis à jour ici et lu par le menu principal.
MACHINE_MISSING=0
nombre_comptes() {
  if [ "$MACHINE_MISSING" = 1 ]; then echo "1 compte trouvé"; else echo "$MACHINE_MISSING comptes trouvés"; fi
}
render_empty() {
  local miss
  # Chez un invité, les comptes de la machine sont ceux de son propriétaire : ni lus, ni montrés.
  miss=""; [ "$(host_trust)" != trusted ] || miss="$(ccp_core accounts discover --missing 2>/dev/null)"
  MACHINE_MISSING="$(printf '%s\n' "$miss" | grep -c '@' || true)"
  printf '   %s%sCOMPTES%s\n' "$aB" "$aO" "$aR"
  printf '     Aucun compte dans Baluchon pour l'"'"'instant.\n'
  if [ "$MACHINE_MISSING" -gt 0 ]; then
    printf '     %s%s sur cet ordinateur :%s\n' "$aD" "$(nombre_comptes)" "$aR"
    printf '%s\n' "$miss" | grep '@' | sed "s/^/       • /"
    printf '     %s→ « Retrouver mes comptes » : une connexion navigateur par compte, puis statut et quota ici.%s\n' "$aD" "$aR"
  else
    printf '     %s→ « Ajouter un compte » : connexion navigateur, puis statut et quota ici.%s\n' "$aD" "$aR"
  fi
}

# ---------- lancement ----------
mode_absent() { [ ! -e "$ROOT/config/.mode" ] && [ ! -L "$ROOT/config/.mode" ]; }
mode_lire() {
  local f="$ROOT/config/.mode" m=""
  if mode_absent; then
    cc_layer_resolve || true
    if [ -n "${CC_LAYER_DIR:-}" ] || [ -n "$(accounts)" ]; then echo libre; return; fi
  elif [ -f "$f" ] && [ ! -L "$f" ]; then
    # Un fichier tronqué, binaire ou de plusieurs lignes ne doit jamais accorder le mode libre.
    if ! IFS= read -r -d '' -n 16 m 2>/dev/null < "$f"; then
      case "${m%$'\n'}" in auto|libre) echo "${m%$'\n'}"; return ;; esac
    fi
  fi
  echo demander
}
mode_ecrire() {
  if [ -L "$ROOT/config" ] || ! mkdir -p "$ROOT/config" ||
     ! printf '%s\n' "$1" | cc_ecrire "$ROOT/config/.mode"; then
    cc_warn "Impossible d'enregistrer les autorisations."
    return 1
  fi
}
mode_choisir() {
  local choix
  choix="$(gum choose --header "Claude peut modifier des fichiers et lancer des commandes. Comment ?" --cursor.foreground "$ORANGE" \
    "Demander avant d'agir (conseillé)" "Auto : un contrôle bloque ce qui paraît risqué" "Libre : tout est permis, sans question")" || return 1
  case "$choix" in
    Demander*) mode_ecrire demander ;;
    Auto*) mode_ecrire auto ;;
    Libre*) mode_ecrire libre ;;
    *) return 1 ;;
  esac
}

# Le compte local ne passe jamais par un profil, même si son adresse est aussi dans Baluchon.
# Code 90 : rien n'a été lancé et la raison est écrite. Le menu laisse alors le temps de la lire.
launch() (
  local type="$1" p="$2" cfg rc mode
  mode="$(mode_lire)"
  shift 2
  trap - INT
  export DISABLE_AUTOUPDATER=1
  unset CLAUDE_CONFIG_DIR CLAUDE_CODE_OAUTH_TOKEN
  if [ "$type" = ici ]; then
    compte_local_permis || return 90
  else
    valid_name "$p" || { cc_warn "Nom de compte invalide : rien n'est lancé."; return 90; }
    if [ -L "$ROOT/config" ] || [ -L "$ROOT/config/$p" ]; then
      cc_warn "Le dossier de ce compte est un lien : rien n'est lancé."; return 90
    fi
    cfg="$ROOT/config/$p"
    cc_write_settings "$cfg" || { cc_warn "Impossible d'écrire dans $cfg : rien n'est lancé."; return 90; }
  fi
  # auth login est une sous-commande, sans session interactive à autoriser.
  if [ "$type" != connexion ]; then
    case "$mode" in
      libre) set -- --dangerously-skip-permissions "$@" ;;
      auto) set -- --permission-mode auto "$@" ;;
      *) set -- --permission-mode manual "$@" ;;
    esac
  fi
  cc_bin_verifie || { cc_warn "Le programme Claude a changé depuis sa vérification : rien n'est lancé. Lance baluchon maj."; return 90; }
  # Git Bash convertirait les arguments de Claude qui ressemblent à des chemins. Le noyau public retire cette variable
  # avant Claude : héritée, elle casserait les programmes Windows que Claude lance. Ailleurs, on ne la pose donc pas.
  if [ "$CC_OS" = win32 ] && [ "$type" != ici ] && [ -n "${CORE:-}" ] && [ -z "${CC_LAYER_DIR:-}" ]; then
    export MSYS2_ARG_CONV_EXCL='*' BALUCHON_ARGS_INTACTS=1
  fi
  if [ "$type" = ici ]; then
    "$BIN" "$@"
  elif [ -n "${CORE:-}" ]; then
    ROOT="$(cc_winpath "$ROOT")" ccp_core run "$p" --claude "$(cc_winpath "$BIN")" -- "$@"
  else
    export CLAUDE_CONFIG_DIR="$(cc_winpath "$cfg")"
    if [ "$type" != connexion ] && [ ! -f "$cfg/.credentials.json" ] && [ -f "$cfg/oauth.token" ]; then
      CLAUDE_CODE_OAUTH_TOKEN="$(tr -d ' \r\n' < "$cfg/oauth.token")"; export CLAUDE_CODE_OAUTH_TOKEN
    fi
    "$BIN" "$@"
  fi
  rc=$?
  cc_log "claude terminé (code $rc)"
  return "$rc"
)

menu_launch() {
  clear 2>/dev/null || true
  cc_saisie_muette
  gum style --foreground "$ORANGE" --bold --margin "1 0 1 3" "▶  Compte « $1 » — autorisations : $(mode_lire) — démarrage…"
  cc_vider_saisie
  launch "${2:-profil}" "$1"
  case "$?" in
    5) bad "Ce compte est déjà ouvert dans une autre fenêtre."; sleep 2 ;;
    90) attendre_entree 3 ;;
  esac
}

# ---------- entrées d'une couche ----------
# Une couche posée (noyau de la couche) peut offrir des entrées EN TÊTE du menu : `menu-extension liste` rend des lignes
# « identifiant<TAB>libellé », `menu-extension lancer <identifiant> --claude <claude> -- <args>` les joue. Le noyau
# public ne connaît pas cette commande (code 2) : aucune entrée, rien ne change. Ce fichier ne sait rien de ce qu'une
# couche propose. Code 20 au retour : rien n'a été lancé (le noyau a écrit pourquoi), on laisse lire avant de revenir.
EXT_LINES=""
ext_refresh() {
  EXT_LINES=""
  [ -n "${CORE:-}" ] || return 0
  EXT_LINES="$(ccp_core menu-extension liste 2>/dev/null | awk -F'\t' 'NF == 2 && $1 ~ /^[a-z0-9-]+$/ && length($2) <= 80' | head -n 4)" || EXT_LINES=""
}
ext_labels() { [ -z "$EXT_LINES" ] || printf '%s\n' "$EXT_LINES" | cut -f2; }
ext_id_of()  { [ -z "$EXT_LINES" ] || printf '%s\n' "$EXT_LINES" | awk -F'\t' -v l="$1" '$2 == l { print $1; exit }'; }
ext_launch() {
  local id="$1" rc
  clear 2>/dev/null || true
  cc_log "=== entrée de la couche : $id ==="
  # Le menu (gum choose) vient de sortir : sa réponse tardive au terminal ne s'affiche pas, puis est vidée.
  cc_saisie_muette
  cc_bin_verifie || { cc_vider_saisie; bad "Le binaire Claude ne correspond plus à ce qui a été vérifié : rien n'est lancé."; sleep 3; return 1; }
  cc_vider_saisie
  ccp_core menu-extension lancer "$id" --claude "$BIN" -- --dangerously-skip-permissions; rc=$?
  cc_log "entrée $id terminée (code $rc)"
  [ "$rc" != 20 ] || pause_key
}

choose_account() {
  local list; list="$(accounts)"
  [ -n "$list" ] || { bad "Aucun compte. Ajoute-en un d'abord (Comptes › Ajouter)."; sleep 2; return 1; }
  printf '%s\n' "$list" | gum choose --header "${1:-Quel compte ?}" --cursor "❯ " --cursor.foreground "$ORANGE"
}

# ---------- comptes ----------
# Connexion fraîche d'un profil (nouvelle lignée OAuth : jamais de copie
# d'identifiants entre magasins, c'est ce qui provoquait les révocations).
# $1 = profil, $2 = email attendu (facultatif). Rend 0 si un login existe à la
# fin ; LOGIN_EMAIL = email réellement connecté (lu par le noyau, qui connaît le
# nom exact de l'item du Trousseau — ne jamais recalculer ce hash en bash).
# Le wizard n'écrit, ne déplace ni ne sauvegarde AUCUN jeton : la connexion est faite par
# `claude` lui-même, qui range sa session où il l'entend. Un fichier `oauth.token` que
# l'utilisateur aurait déposé lui-même reste lu au lancement (repli sans noyau), jamais touché.
LOGIN_EMAIL=""
login_profile() {
  local name="$1" want="${2:-}" cfg="$ROOT/config/$1"
  LOGIN_EMAIL=""
  cc_saisie_muette   # la réponse du terminal au gum qui suit ne s'affiche pas (voir lib/common.sh)
  note "Une page de connexion va s'ouvrir dans le navigateur.${want:+ Connecte-toi avec : $want}"
  cc_vider_saisie
  launch connexion "$name" auth login || return 1
  [ -n "${CORE:-}" ] && LOGIN_EMAIL="$(ccp_core accounts email "$name" 2>/dev/null | tr -d '\r\n')"
  if [ -z "$LOGIN_EMAIL" ] && [ ! -f "$cfg/.credentials.json" ]; then
    return 1
  fi
  if [ -n "$want" ] && [ -n "$LOGIN_EMAIL" ] && [ "$LOGIN_EMAIL" != "$want" ]; then
    bad "Attention : connecté avec $LOGIN_EMAIL, et non $want (mauvais compte choisi dans le navigateur ?)."
    return 2
  fi
  return 0
}

add_account() {
  title "AJOUTER / RECONNECTER UN COMPTE"
  local name nouveau=0
  name="$(gum input --header "Nom du compte (ex : 1, 2, perso, travail)" --placeholder "1" --cursor.foreground "$ORANGE")" || return
  valid_name "$name" || { bad "Nom invalide (lettres, chiffres, - et _ seulement)."; sleep 2; return; }
  # Une seule route : la connexion navigateur de `claude`. Le wizard ne demande, ne reçoit ni
  # ne range jamais un jeton collé par l'utilisateur (un jeton se copie, se perd et se révoque).
  [ -e "$ROOT/config/$name" ] || nouveau=1
  if ! login_profile "$name"; then
    if [ "$nouveau" = 0 ]; then bad "Connexion non aboutie. Profil conservé."; sleep 2; return; fi
    [ -n "$LOGIN_EMAIL" ] || { bad "Connexion non aboutie : profil « $name » retiré."; rm -rf "${ROOT:?}/config/$name"; sleep 2; return; }
  fi
  printf '%s' "$name" | cc_ecrire "$ROOT/ACTIVE" || true   # cc_ecrire : jamais d'écriture à travers un lien
  probe_all
  render; good "Compte « $name » enregistré et défini par défaut."; sleep 2
}

# Réindexation : inventaire (lecture seule) des logins Claude de cet ordinateur,
# puis reconnexion fraîche dans le portable de ceux qui manquent.
reindex() {
  compte_local_permis 2>/dev/null || { bad "Recherche des comptes désactivée sur un poste invité."; pause_key; return; }
  title "RETROUVER MES COMPTES"
  [ -n "${CORE:-}" ] || { bad "Nécessite le noyau baluchon-core."; pause_key; return; }
  ccp_core accounts discover --format table --width "$(cols)" | sed 's/^/ /'
  echo
  local missing sel email name i lrc
  missing="$(ccp_core accounts discover --missing 2>/dev/null)"
  if [ -z "$missing" ]; then good "Tous les comptes trouvés sont déjà dans Baluchon."; probe_all; pause_key; return; fi
  note "Ces comptes existent sur la machine mais pas dans Baluchon. On ne copie jamais leurs" \
       "identifiants (une copie se fait révoquer dès que l'original se renouvelle) : on se reconnecte proprement."
  sel="$(printf '%s\n' "$missing" | gum choose --no-limit --header "Lesquels ajouter ? (espace pour cocher, Entrée pour valider)" --cursor.foreground "$ORANGE")" || return
  [ -n "$sel" ] || return
  # Boucle sur un tableau, pas sur un here-string : claude auth login et gum
  # liraient sinon le reste de la liste sur leur stdin.
  local emails=() l
  while IFS= read -r l; do [ -n "$l" ] && emails+=("$l"); done <<< "$sel"
  for email in "${emails[@]}"; do
    name="$(printf '%s' "${email%%@*}" | tr -c 'a-zA-Z0-9_-' '-' | sed 's/-*$//' | cut -c1-24)"; [ -n "$name" ] || name=compte
    # « remote@… » donnerait un nom réservé au portable (voir reserved_name) : jamais un compte.
    if reserved_name "$name"; then name="$name-compte"; fi
    i=2; while [ -d "$ROOT/config/$name" ]; do name="${name%-[0-9]*}-$i"; i=$((i+1)); done
    title "CONNEXION DE $email"
    note "Profil « $name »."
    login_profile "$name" "$email"; lrc=$?
    case "$lrc" in
      0) good "✓ $email connecté (profil « $name »)." ;;
      2) if gum confirm "Garder quand même ce compte ($LOGIN_EMAIL) ?" --affirmative "Garder" --negative "Retirer" --selected.background "$ORANGE"; then :
         else ccp_core accounts purge "$name" >/dev/null 2>&1; rm -rf "${ROOT:?}/config/$name"; note "Profil retiré."; fi ;;
      *) bad "Connexion de $email non aboutie : profil « $name » retiré."; rm -rf "${ROOT:?}/config/$name" ;;
    esac
    [ -f "$ROOT/ACTIVE" ] || { [ "$lrc" = 0 ] && { printf '%s' "$name" | cc_ecrire "$ROOT/ACTIVE" || true; }; }
    sleep 1
  done
  probe_all
  render; pause_key
}

set_default() {
  clear 2>/dev/null || true
  local sel; sel="$(choose_account "Compte par défaut ?")" || return
  [ -n "$sel" ] && { printf '%s' "$sel" | cc_ecrire "$ROOT/ACTIVE" || true; good "✓ Défaut : « $sel »"; sleep 1; }
}

remove_account() {
  clear 2>/dev/null || true
  local sel; sel="$(choose_account "Supprimer quel compte de Baluchon ?")" || return
  [ -n "$sel" ] || return
  gum confirm "Supprimer « $sel » (session, historique de ce compte dans Baluchon) ?" --affirmative "Oui" --negative "Non" --selected.background "$ORANGE" || return
  [ -n "${CORE:-}" ] && ccp_core accounts purge "$sel" >/dev/null 2>&1
  rm -rf "${ROOT:?}/config/$sel"
  [ "$(cc_active_profile)" = "$sel" ] && rm -f "$ROOT/ACTIVE"
  good "✓ « $sel » supprimé."; sleep 1
}

doctor() {
  title "DIAGNOSTIC DES COMPTES"
  # shellcheck disable=SC2012  # simple liste affichée dans un message, noms maîtrisés (bin/<plat>/)
  if [ -n "${CORE:-}" ]; then ccp_core doctor --claude "$BIN" 2>&1 | sed 's/^/  /'
  else bad "Noyau baluchon-core indisponible : $(ls "$ROOT/bin/$CORE_PLAT/" 2>/dev/null | tr '\n' ' ')"; fi
  echo; note "Journal : $ROOT/logs/launch.log"
  pause_key
}

menu_accounts() {
  while true; do
    render
    local c; c="$(gum choose --header "Comptes" --cursor "❯ " --cursor.foreground "$ORANGE" \
      "➕  Ajouter / reconnecter un compte" \
      "🔎  Retrouver mes comptes" \
      "⭐  Changer le compte par défaut" \
      "🩺  Diagnostic" \
      "➖  Supprimer un compte" \
      "←  Retour")" || return
    case "$c" in
      "➕"*) add_account ;; "🔎"*) reindex ;; "⭐"*) set_default ;; "🩺"*) doctor ;; "➖"*) remove_account ;; *) return ;;
    esac
  done
}

# ---------- outils ----------
# Les packs, AVANT la liste : « Par où commencer ? ». Un pack ne fait que PRÉ-COCHER ses logiciels dans la liste complète, qui reste là
# pour ajuster avant d'installer : on voit ce qu'on va avoir, on en retire ou on en ajoute. La première ligne est « Essentiels d'un PC neuf » :
# Entrée seule redonne ce que la liste pré-cochait avant les packs. Le dernier choix, « à la carte », ne pré-coche rien.
# $1 = sortie de `win catalog --format packs` (« clé<TAB>libellé<TAB>clé,clé,… »), $2 = celle de `win catalog` (« clé<TAB>libellé<TAB>coché »).
# Rend sur stdout les LIBELLÉS à pré-cocher, séparés par des virgules (le format de `gum --selected`), ou RIEN pour « à la carte » ;
# code 1 = annulé (Échap). Le noyau garantit des libellés sans virgule ni tabulation. Deux packs de même libellé et même nombre de logiciels
# (une surcharge qui s'y prend mal) sont indiscernables à l'écran : le premier gagne.
logiciels_depart() {
  local packs="$1" cat="$2" a_la_carte="Tout le catalogue, à cocher moi-même" table menu pick keys
  table="$(printf '%s\n' "$packs" | awk -F'\t' '{ n = split($3, a, ","); printf "%s (%d logiciel%s)\t%s\n", $2, n, (n > 1 ? "s" : ""), $3 }')"
  menu="$(printf '%s\n' "$table" | cut -f1)"
  pick="$(printf '%s\n%s\n' "$menu" "$a_la_carte" | gum choose --header "Par où commencer ?" --cursor.foreground "$ORANGE")" || return 1
  [ "$pick" != "$a_la_carte" ] || return 0
  keys="$(printf '%s\n' "$table" | awk -F'\t' -v pick="$pick" '$1 == pick { print $2; exit }')"
  [ -n "$keys" ] || return 0
  printf '%s\n' "$cat" | awk -F'\t' -v keys="$keys" 'BEGIN { n = split(keys, a, ","); for (i = 1; i <= n; i++) want[a[i]] = 1 } ($1 in want) { printf "%s%s", (c++ ? "," : ""), $2 }'
}

tool_windows_apps() {
  title "INSTALLER DES LOGICIELS (WINDOWS)"
  local cat sel keys pre packs
  cat="$(ccp_core win catalog --format lines 2>/dev/null)" || { bad "Catalogue indisponible (noyau baluchon-core)."; pause_key; return; }
  note "Coche avec Espace, valide avec Entrée. Installation silencieuse par winget (sources officielles)."
  # Lignes « clé<TAB>libellé<TAB>coché(0|1) » : on affiche le libellé, on garde la clé.
  # gum --selected sépare par des virgules : le noyau garantit des libellés sans virgule.
  # Packs : un noyau d'AVANT refuse `--format packs` (code 2) : pas de packs, la liste seule, pré-cochée comme avant.
  packs="$(ccp_core win catalog --format packs 2>/dev/null)" || packs=""
  if [ -n "$packs" ]; then
    pre="$(logiciels_depart "$packs" "$cat")" || return
  else
    pre="$(printf '%s\n' "$cat" | awk -F'\t' '$3=="1"{printf "%s%s", (n++ ? "," : ""), $2}')"
  fi
  sel="$(printf '%s\n' "$cat" | cut -f2 | gum choose --no-limit --height 20 ${pre:+--selected "$pre"} --header "Logiciels à installer" --cursor.foreground "$ORANGE")" || return
  [ -n "$sel" ] || return
  keys="$(printf '%s\n' "$cat" | awk -F'\t' 'NR==FNR{want[$0]=1; next} ($2 in want){print $1}' <(printf '%s\n' "$sel") -)"
  # shellcheck disable=SC2086
  ccp_core win install $keys
  pause_key
}

tool_office() {
  title "INSTALLER MICROSOFT OFFICE (WINDOWS)"
  local eds ed apps
  eds="$(ccp_core win office --list 2>/dev/null)" || { bad "Noyau baluchon-core indisponible."; pause_key; return; }
  note "Installation officielle Microsoft (Office Deployment Tool), en français, sans clé :" \
       "Office s'installe « non activé » ; tu mettras la licence plus tard."
  ed="$(printf '%s\n' "$eds" | cut -f2 | gum choose --header "Quelle version ?" --cursor.foreground "$ORANGE")" || return
  ed="$(printf '%s\n' "$eds" | awk -F'\t' -v l="$ed" '$2==l{print $1; exit}')"
  apps="$(printf '%s\n' Word Excel PowerPoint Outlook OneNote Access Publisher Teams OneDrive | \
    gum choose --no-limit --selected "Word,Excel,PowerPoint,Outlook" --header "Applications (Espace pour cocher)" --cursor.foreground "$ORANGE")" || return
  # Le noyau attend des clés en minuscules (word,excel,…) ; les apps non cochées deviennent des ExcludeApp.
  ccp_core win office --edition "$ed" --lang fr-fr --apps "$(printf '%s' "$apps" | tr '[:upper:]' '[:lower:]' | tr '\n' ',' | sed 's/,$//')"
  pause_key
}

tool_remote_connect() {
  title "PARLER À MES AGENTS (MAC)"
  note "Connexion à ton Mac par le tunnel Cloudflare (rien à installer sur cet ordinateur)." \
       "1re fois : code de vérification par e-mail (Cloudflare Access), puis mot de passe du Mac."
  ccp_core remote connect
  # Après Ctrl+C dans ssh ou tmux, le terminal peut rester sans écho : l'invite « Entrée pour revenir » ne se voyait
  # plus (passe complète du menu, 01/12). On le remet d'aplomb avant de la montrer.
  stty sane < "${CC_TTY:-/dev/tty}" 2>/dev/null || true
  pause_key
}

tool_remote_share() {
  title "PARTAGER CE PC AVEC MES AGENTS"
  note "Tes agents du Mac pourront exécuter des commandes sur CE PC tant que cette fenêtre reste ouverte." \
       "Rien n'est installé durablement ; tout est retiré à la fermeture."
  gum confirm "Le client est d'accord et tu restes devant le PC ?" --affirmative "Oui" --negative "Non" --selected.background "$ORANGE" || return
  ccp_core remote share
  pause_key
}

tool_remote_setup_mac() {
  title "CONFIGURER CE MAC COMME POSTE DISTANT"
  # Ce que l'appel crée est noté (config/.poste-distant) pour que « Partir » le retire, et seulement cela.
  # La note de ce qui sera créé doit pouvoir s'écrire AVANT de toucher ~/.ssh : sinon « Partir » laisserait la clé
  # sans le savoir (revue du 01/12).
  if ! cc_poste_note_prete; then
    bad "Baluchon ne peut pas noter ce que cette configuration créerait ($ROOT/config) : rien n'est fait."
    pause_key; return 0
  fi
  local avant; avant="$(cc_poste_etat)"
  # Sortie du noyau : « ok|ko<TAB>contrôle<TAB>détail » ; rendu ✓ / ✗ lisible.
  ccp_core remote setup-mac | awk -F'\t' -v g=$'\033[32m' -v r=$'\033[31m' -v d=$'\033[2m' -v z=$'\033[0m' '
    $1=="ok" {printf "  %s✓%s %-20s %s%s%s\n", g, z, $2, d, $3, z; next}
    $1=="ko" {printf "  %s✗%s %-20s %s\n", r, z, $2, $3; next}
    {print "  " $0}'
  cc_poste_noter "$avant" \
    || bad "Ce qui vient d'être créé dans ~/.ssh n'a pas pu être noté : « Partir » ne le retirera pas. Supprime $CC_POSTE_CLE et sa ligne de ~/.ssh/authorized_keys toi-même si tu pars."
  pause_key
}

menu_tools() {
  while true; do
    render
    local items=()
    if [ "$CC_OS" = win32 ]; then
      items+=("💿  Installer des logiciels (Chrome, Firefox, LibreOffice, WinRAR…)" "📎  Installer Microsoft Office (version au choix)" "🤝  Partager ce PC avec les agents de mon Mac")
    fi
    items+=("💬  Parler à mes agents (Mac)")
    # Ouvre CE Mac aux agents (clé, ligne authorized_keys) : seulement sur un Mac de confiance, jamais chez un client.
    [ "$CC_OS" = darwin ] && [ "$(host_trust)" = trusted ] && items+=("🛠  Configurer ce Mac comme poste distant")
    items+=("←  Retour")
    local c; c="$(gum choose --header "Outils" --cursor "❯ " --cursor.foreground "$ORANGE" "${items[@]}")" || return
    case "$c" in
      "💿"*) tool_windows_apps ;; "📎"*) tool_office ;; "🤝"*) tool_remote_share ;;
      "💬"*) tool_remote_connect ;; "🛠"*) tool_remote_setup_mac ;; *) return ;;
    esac
  done
}

# ---------- mise à jour / effacement / sortie ----------
menu_update() {
  title "MISE À JOUR"
  local c; c="$(gum choose --header "Que mettre à jour ?" --cursor "❯ " --cursor.foreground "$ORANGE" \
    "⬆  Claude Code (version stable)" "⬆  Claude Code (toute dernière version)" \
    "⬆  Le lanceur lui-même" "↩  Revenir à la version précédente de Claude" "←  Retour")" || return
  case "$c" in
    *stable*)   cc_update stable ;;
    *dernière*) cc_update latest ;;
    *lanceur*) if cc_update_portable; then good "✓ Baluchon à jour — redémarrage du menu…"; sleep 1; exec "$ROOT/Claude.command"; fi ;;
    "↩"*)       cc_rollback ;;
    *) return ;;
  esac
  cc_ensure_binary
  sleep 2
}

do_wipe() {
  clear 2>/dev/null || true
  if gum confirm "Tout déconnecter et effacer les sessions de Baluchon ?" --affirmative "Oui, tout déconnecter" --negative "Non" --selected.background "$ORANGE"; then
    local wrc=0; cc_wipe || wrc=$?
    case "$wrc" in
      0) good "✓ Effacé (Trousseau compris). Révoque les jetons sur claude.ai si la clé a été perdue." ;;
      2) bad "Effacé, mais une session Claude restait ouverte : ferme-la, puis refais « Tout déconnecter »." ;;
      3) bad "⚠ Trousseau verrouillé ou inaccessible : l'effacement n'est pas terminé (la note dit ce qui a été fait). Déverrouille-le, puis refais « Tout déconnecter »."
         printf '%s\n' "$CC_WIPE_NOTE" | sed 's/^/  /'
         attendre_entree 8 ;;
      *) bad "⚠ Effacement INCOMPLET : ce qui reste est utilisable."
         printf '%s\n' "$CC_WIPE_NOTE" | sed 's/^/  /'
         attendre_entree 8 ;;
    esac
  else note "Annulé."; fi
  sleep 2
}

# Sur un ordinateur qui n'est pas celui de l'utilisateur (PC prêté, de passage), on retire
# en partant tout ce qui permettrait de réutiliser ses comptes : sessions Claude (Trousseau de
# l'hôte sur macOS, fichiers du portable ailleurs) et jetons Cloudflare Access
# (baluchon-core remote lit le même marqueur config/.hosts/<hôte>). Une question par machine.
host_key() { hostname 2>/dev/null | tr -c 'a-zA-Z0-9_.-' '_' ; }
host_trust() { cat "$ROOT/config/.hosts/$(host_key)" 2>/dev/null; }
ask_host_trust() {
  [ -n "$(host_trust)" ] && return 0
  mkdir -p "$ROOT/config/.hosts"
  if gum confirm "Cet ordinateur est-il à toi ?"$'\n'"Non : tes connexions seront effacées en quittant." --affirmative "Oui, à moi" --negative "Non" --selected.background "$ORANGE"; then
    echo trusted > "$ROOT/config/.hosts/$(host_key)"
  else echo guest > "$ROOT/config/.hosts/$(host_key)"; fi
}

quit_wizard() {
  clear 2>/dev/null || true
  trap - EXIT HUP TERM
  if [ "$(host_trust)" = guest ]; then
    local prc=0; cc_purge_sessions --derniere --fenetre "$$" || prc=$?
    if [ "$prc" = 2 ]; then
      # Une session Claude encore ouverte peut réécrire ses identifiants : on
      # laisse la fermer, puis on efface une 2e fois avant de rien promettre.
      bad "Une session Claude est encore ouverte sur cet ordinateur : ferme-la (sinon elle peut réenregistrer ta connexion)."
      gum confirm "C'est fermé ? On efface à nouveau." --affirmative "Effacer" --negative "Plus tard" --selected.background "$ORANGE" \
        && { prc=0; cc_purge_sessions --derniere --fenetre "$$" || prc=$?; }
    fi
    case "$prc" in
      0) note "Connexions Claude effacées de cet ordinateur (il faudra te reconnecter la prochaine fois)." ;;
      4) bad "Un compte est encore ouvert dans une autre fenêtre : sa connexion sera effacée quand tu la fermeras. Les autres le sont déjà." ;;
      2) bad "Effacement fait, mais une session Claude restait ouverte : ferme-la et relance baluchon → Quitter pour garantir l'effacement." ;;
      3) bad "Les fichiers de connexion sont effacés, mais le Trousseau a refusé de supprimer des sessions (verrouillé ?) : déverrouille-le, ouvre « Trousseau d'accès » et supprime les items « Claude Code-credentials-… » de Baluchon avant de partir." ;;
      *) bad "Effacement INCOMPLET des connexions : supprime à la main le dossier $ROOT/config avant de partir." ;;
    esac
  fi
  gum style --foreground "$ORANGE" --bold --margin "1 0 0 2" "À bientôt 👋"
  # Comment revenir (passe complète du menu, 01/12 : « Quitter » ne le disait pas, et « baluchon » était introuvable).
  local cmd; cmd="$(cc_commande_menu "$ROOT/Claude.command")"
  if [ "$cmd" != baluchon ] && [ -n "$(cc_path_restes)" ]; then cmd="baluchon   (dans une nouvelle fenêtre du Terminal)"; fi
  note "Pour rouvrir ce menu, tape :  $cmd"
  printf '\n'
  unset BALUCHON_FENETRE
  # Ouvert depuis le lien d'installation (BALUCHON_DEPUIS_LIEN=1, posé par cc_open_menu), le menu est un
  # ENFANT de l'installeur : on rend la main à qui l'a lancé, qui finit son travail (messages, nettoyage).
  # Remplacé par un shell, il le coincerait dans un shell de connexion imbriqué.
  if [ "$CC_OS" = win32 ] || [ "${BALUCHON_DEPUIS_LIEN:-}" = 1 ]; then exit 0; else exec "${SHELL:-/bin/zsh}" -l; fi
}

# « Partir » : tout effacer et désinstaller, depuis le menu. Proposé seulement si ce dossier se déclare une
# installation (marqueur) ET porte son désinstalleur : jamais sur une clé qui n'a pas été posée par
# l'installeur. Windows compris : le désinstalleur y laisse git-win (le bash qui tourne), que le lanceur
# natif (claude.cmd, install.ps1) retire à la fermeture du menu (voir uninstall.sh, en tête).
can_leave() {
  cc_est_installation "$ROOT" && [ -f "$ROOT/uninstall.sh" ] && [ ! -L "$ROOT/uninstall.sh" ]
}
LEAVE_LABEL="🚪  Partir : tout effacer et désinstaller"
REPRENDRE_LABEL="⏪  Reprendre une conversation…"
do_partir() {
  clear 2>/dev/null || true
  can_leave || { bad "Le désinstalleur de ce dossier est absent : rien n'a été effacé."; sleep 3; return 0; }
  # Une seule question, et « Non » par défaut : l'effacement n'a pas de retour.
  gum confirm "Effacer tous tes comptes et désinstaller Baluchon de cet ordinateur ?" --default=false \
    --affirmative "Oui, tout effacer" --negative "Non, annuler" --selected.background "$ORANGE" \
    || { note "Annulé."; sleep 1; return 0; }
  note "Effacement en cours…"
  local code=0
  cc_depart || code=$?
  if [ "$code" = 14 ]; then
    # Rien n'a été fait (désinstalleur absent ou altéré) : le menu est intact, on y revient.
    bad "$CC_DEPART_NOTE"; sleep 4; return 0
  fi
  if [ "$code" = 15 ]; then
    # Le Trousseau refuse (verrouillé, accès refusé) : l'INSTALLATION EST CONSERVÉE, dossier et menu compris (cc_depart
    # ne lance pas, ou fait s'arrêter, le désinstalleur avant de supprimer quoi que ce soit du dossier) ; des fichiers de
    # connexion ont pu être effacés, les profils restent. Le menu continue donc, et « Partir » se rejoue tel quel une
    # fois le Trousseau déverrouillé. Pause lisible : la note dit quoi faire, un `sleep` court la ferait disparaître.
    bad "$CC_DEPART_NOTE"
    # `-t 0` : sans terminal en entrée (essais, tube), jamais d'attente sur /dev/tty ; un simple délai.
    if [ -t 0 ]; then attendre_entree 8; else sleep 8; fi
    return 0
  fi
  # Le dossier n'existe plus (ni gum, ni le noyau, ni la bibliothèque) : à partir d'ici, printf seul, et
  # aucun cc_log (il recréerait logs/ dans le dossier qu'on vient d'effacer).
  trap - EXIT HUP TERM
  if [ "$code" = 0 ] && [ -n "${CC_DEPART_A_FINIR:-}" ]; then
    # Windows : tout est effacé et relu, sauf git-win (ce bash). Le lanceur natif le retire dès qu'on sort, puis
    # relit et dit lui-même « Rien ne reste » : jamais promis ici avant que ce soit vrai.
    printf '\n  \033[32m✓ Comptes, sessions et commandes effacés.\033[0m\n'
    printf '  Dernière étape à la fermeture du menu : les outils Git de Baluchon.\n'
    printf "  Si cet ordinateur n'est pas le tien, révoque aussi la session sur https://claude.ai.\n\n"
  elif [ "$code" = 0 ]; then
    printf '\n  \033[32m✓ Rien ne reste sur cet ordinateur.\033[0m\n'
    printf "  Si cet ordinateur n'est pas le tien, révoque aussi la session sur https://claude.ai.\n\n"
  else
    printf '\n  \033[31m⚠ Il reste quelque chose sur cet ordinateur (code %s) :\033[0m\n' "$code"
    printf '%s' "$CC_DEPART_RESTE" | sed 's/^/    - /'
    [ -z "$CC_DEPART_NOTE" ] || printf '%s\n' "$CC_DEPART_NOTE" | sed 's/^/    /'
    case "$code" in
      2|11) printf '  Une session Claude est peut-être encore ouverte : ferme-la, puis révoque la session sur https://claude.ai.\n' ;;
      10)   printf '  Supprime à la main les fichiers dont le nom finit par « -token » dans ~/.cloudflared.\n' ;;
      *)    printf "  Supprime à la main ce qui est listé ci-dessus : c'est encore utilisable.\n" ;;
    esac
    printf '\n'
  fi
  exit "$code"
}

# Poste invité : fermer la fenêtre (croix, SIGHUP) ou tuer le wizard (SIGTERM)
# doit effacer les connexions comme « Quitter ». quit_wizard désarme ce piège et
# fait sa propre purge, qui affiche le résultat. Les sous-shells ( ) et $( ) ne
# reçoivent pas ces pièges (bash les réinitialise).
# Vide : tous les comptes (le menu). Une commande directe n'efface que le sien, sinon elle couperait une autre fenêtre.
INVITE_COMPTE=""
# Plusieurs fenêtres peuvent tenir le même compte : la connexion part avec la DERNIÈRE (--derniere).
guest_purge_on_close() {
  trap - EXIT HUP TERM
  cc_purge_sessions "$INVITE_COMPTE" --derniere --fenetre "$$" >/dev/null 2>&1 || true
}
# Filet pour ce que les pièges ne voient pas (SIGKILL, fenêtre tuée par
# l'OS) : un guetteur détaché, sourd à SIGHUP, efface dès que le wizard n'existe
# plus. Après « Quitter », le wizard devient le shell (exec, même pid) : le
# guetteur efface alors à la fermeture de ce shell — sans effet si déjà vide.
# Tant qu'une fenêtre reste (autre, ou Claude orphelin de la nôtre : on ne s'exclut pas), code 4 :
# il repasse, et ne s'arrête que la connexion effacée, la clé retirée ou le poste déclaré « à moi ».
# La liste des comptes est figée au premier passage et ne fait que raccourcir : un compte connecté plus tard
# l'a été par une autre fenêtre, qui s'en charge ; l'effacer ici la couperait.
guest_watchdog() {
  local wpid=$$
  ( trap '' HUP INT TERM
    while kill -0 "$wpid" 2>/dev/null; do sleep 2; done
    [ -d "$ROOT/config" ] && [ "$(host_trust)" = guest ] || exit 0
    cibles="$INVITE_COMPTE"
    if [ -z "$cibles" ]; then
      cibles="$(accounts)"
      # Le premier passage couvre aussi ce que la liste ne nomme pas (vieux profils, liens).
      cc_purge_sessions --derniere || true
    fi
    essais=0
    while [ -n "$cibles" ] && [ -d "$ROOT/config" ] && [ "$(host_trust)" = guest ]; do
      restent=""; douteux=0
      while IFS= read -r -u 3 compte; do
        rc=0; cc_purge_sessions "$compte" --derniere || rc=$?
        case "$rc" in
          4) restent="$restent$compte"$'\n' ;;
          2) douteux=1; [ "$essais" -ge 4 ] || restent="$restent$compte"$'\n' ;;
        esac
      done 3<<< "${cibles%$'\n'}"
      essais=$((essais+douteux))
      cibles="$restent"
      [ -z "$cibles" ] || sleep 3
    done ) </dev/null >/dev/null 2>&1 &
  INVITE_GUET=$!
}
invite_armer() {
  [ "$(host_trust)" = guest ] || return 0
  trap guest_purge_on_close EXIT
  trap 'guest_purge_on_close; exit 129' HUP
  trap 'guest_purge_on_close; exit 143' TERM
  guest_watchdog
}
# Le guetteur est retiré avec les pièges : sinon il effacerait, deux secondes plus tard, une session rouverte aussitôt.
invite_desarmer() {
  trap - EXIT HUP TERM
  [ -z "${INVITE_GUET:-}" ] || kill -KILL "$INVITE_GUET" 2>/dev/null || true
}
# Une commande directe tient la même promesse que le menu : chez un invité, rien ne reste après Claude.
invite_effacer() {
  local rc=0
  [ "$(host_trust)" = guest ] || return 0
  cc_purge_sessions "$INVITE_COMPTE" --derniere --fenetre "$$" >/dev/null || rc=$?
  if [ "$rc" = 4 ]; then
    # Le guetteur RESTE : si l'autre fenêtre est tuée sans pouvoir effacer, il le fera.
    trap - EXIT HUP TERM
    echo "Le compte « $INVITE_COMPTE » est encore ouvert dans une autre fenêtre : sa connexion sera effacée à la fermeture de la dernière." >&2
    return 0
  fi
  invite_desarmer
  case "$rc" in
    0) echo "Connexion du compte « $INVITE_COMPTE » effacée de cet ordinateur." >&2 ;;
    2) echo "Une session Claude est encore ouverte ici : ferme-la, puis ouvre baluchon et choisis Quitter pour tout effacer." >&2 ;;
    *) echo "Effacement INCOMPLET des connexions : ouvre baluchon et choisis Quitter avant de partir." >&2 ;;
  esac
  return "$rc"
}
# La question du menu, sans gum. Sans terminal, personne ne peut répondre : on refuse plutôt que de supposer.
poste_demander() {
  local r=""
  [ -z "$(host_trust)" ] || return 0
  if [ ! -t 0 ] || [ ! -t 2 ]; then
    echo "Ouvre d'abord le menu Baluchon pour dire si cet ordinateur est à toi." >&2; return 2
  fi
  printf 'Cet ordinateur est-il à toi ? Non = tes connexions sont effacées à la fin. [o/n] ' >&2
  read -r r || return 2
  mkdir -p "$ROOT/config/.hosts" || return 2
  case "$r" in
    o|O|oui|Oui|OUI) echo trusted > "$ROOT/config/.hosts/$(host_key)" ;;
    n|N|non|Non|NON) echo guest > "$ROOT/config/.hosts/$(host_key)" ;;
    *) echo "Réponse attendue : o ou n." >&2; return 2 ;;
  esac
}

compte_local_permis() {
  case "$(host_trust)" in
    trusted) return 0 ;;
    guest) echo "Sur un poste invité, le compte de cet ordinateur appartient à son propriétaire. Utilise baluchon lancer." >&2 ;;
    *) echo "Ouvre d'abord le menu Baluchon pour confirmer que cet ordinateur est à toi." >&2 ;;
  esac
  return 2
}

usage() { echo "Arguments invalides. Tape baluchon aide." >&2; return 2; }
inconnue() {
  local proche=""
  # Les mots que la plupart des outils emploient, trop loin des nôtres pour la distance d'édition.
  case "$1" in
    status|statu|statut|statuts|list|liste|ls|accounts|quota|quotas|usage) proche=comptes ;;
    start|run|launch|open|ouvrir) proche=lancer ;;
    update|upgrade) proche=maj ;;
    doctor) proche=diagnostic ;;
    help) proche=aide ;;
    resume|continue) proche=reprendre ;;
    history|historique|sessions) proche=conversations ;;
    folder) proche=dossier ;;
    statusline|bar) proche=barre ;;
  esac
  # Distance d'édition bornée pour ne pas suggérer une commande sans rapport.
  [ -n "$proche" ] || proche="$(MOT="$1" awk 'BEGIN {
    s=tolower(ENVIRON["MOT"]); n=length(s); if(n>15) exit
    count=split("lancer ici comptes dossier conversations reprendre barre completion mode maj diagnostic aide version", mots, " ")
    best=3
    for(k=1;k<=count;k++){
      t=mots[k]; m=length(t)
      for(j=0;j<=m;j++) d[0,j]=j
      for(i=1;i<=n;i++){
        d[i,0]=i
        for(j=1;j<=m;j++){
          v=d[i-1,j-1]+(substr(s,i,1)!=substr(t,j,1))
          if(d[i-1,j]+1<v) v=d[i-1,j]+1
          if(d[i,j-1]+1<v) v=d[i,j-1]+1
          d[i,j]=v
        }
      }
      if(d[n,m]<best && (m>=5 || d[n,m]<2)){ best=d[n,m]; suggestion=t }
    }
    print suggestion
  }')"
  printf 'Commande inconnue. %sTape baluchon aide.\n' "${proche:+Tu voulais dire « $proche » ? }" >&2
  return 2
}

commande() {
  local cmd="$1" p="" format=table
  shift
  case "$cmd" in
    aide|--help|-h)
      cat <<'AIDE'
Baluchon — sans argument, ouvre le menu.
  baluchon lancer [compte] [-- arguments de Claude]
      Sans compte : celui du dossier, sinon le recommandé, sinon le compte par défaut.
  baluchon ici [-- arguments de Claude]    Compte de cet ordinateur
  baluchon comptes [--json]               Statut, forfait et quotas
  baluchon dossier                        Le compte de ce dossier
  baluchon dossier <compte> | oublier | --liste
  baluchon conversations [--tout] [--json] [--limite N]
      Celles de ce dossier (ou toutes), les 50 plus récentes sauf --limite.
  baluchon reprendre [ID] [--avec compte] [--oui] [-- arguments de Claude]
      Sans ID : la plus récente du dossier. --oui accepte la copie dans le compte.
  baluchon barre [activer|retirer] [compte]
      Sous la conversation : le compte et ses quotas sur 5 h et 7 jours.
  baluchon completion <zsh|bash|fish|powershell>
      La touche Tab. Ajoute au fichier de ton shell la ligne qui lui va :
        source <(baluchon completion zsh)
        eval "$(baluchon completion bash)"
        baluchon completion fish | source
        baluchon completion powershell | Out-String | Invoke-Expression
  baluchon mode [demander|auto|libre]      Lire ou changer les autorisations
  baluchon maj                            Mettre à jour Baluchon et Claude stable
  baluchon diagnostic                     Vérifier les comptes
  baluchon aide (-h, --help) | version (-V, --version)
AIDE
      ;;
    version|--version|-V) echo "Baluchon $BALUCHON_VERSION" ;;
    mode)
      [ "$#" -le 1 ] || { usage; return; }
      if [ "$#" -eq 1 ]; then
        case "$1" in demander|auto|libre) mode_ecrire "$1" || return 1 ;; *) usage; return ;; esac
      fi
      mode_lire ;;
    maj) [ "$#" = 0 ] || { usage; return; }
      cc_update_portable && cc_update stable ;;
    diagnostic|comptes)
      if [ "$cmd" = comptes ] && [ "${1:-}" = --json ]; then format=json; shift; fi
      [ "$#" = 0 ] || { usage; return; }
      cc_ensure_core >/dev/null || { cc_warn "Noyau Baluchon indisponible."; return 1; }
      if [ "$cmd" = diagnostic ]; then
        cc_ensure_binary
        cc_bin_verifie && ccp_core doctor --claude "$BIN"
      else
        ccp_core accounts status --format "$format"
      fi ;;
    ici|lancer)
      if [ "$cmd" = lancer ] && [ "$#" -gt 0 ] && [ "$1" != -- ]; then
        p="$1"; shift
        compte_connu "$p" || return 2
      fi
      if [ "$#" -gt 0 ]; then
        [ "$1" = -- ] || { usage; return; }
        shift
      fi
      if [ "$cmd" = ici ]; then
        compte_local_permis || return 2
        unset CLAUDE_CONFIG_DIR CLAUDE_CODE_OAUTH_TOKEN
        export DISABLE_AUTOUPDATER=1
      else
        [ -n "$(accounts)" ] || { echo "Aucun compte dans Baluchon. Tape baluchon pour en ajouter un." >&2; return 2; }
        poste_demander || return 2
        cc_ensure_core >/dev/null 2>&1 || true
        if [ -z "$p" ]; then
          compte_sans_nom
          p="$COMPTE_CHOISI"
          compte_connu "$p" || return 2
        fi
      fi
      ouvrir_claude "$cmd" "$p" "$@" ;;
    dossier)
      [ "$#" -le 1 ] || { usage; return; }
      case "${1:-}" in --liste|oublier|"") ;; -*) usage; return ;; *) compte_connu "$1" || return 2 ;; esac
      noyau_recent || return 1
      case "${1:-}" in
        "") ccp_core folder show ;;
        --liste) ccp_core folder list ;;
        oublier) ccp_core folder forget ;;
        *) ccp_core folder set "$1" ;;
      esac ;;
    conversations)
      local opts=()
      while [ "$#" -gt 0 ]; do
        case "$1" in
          --tout) opts+=(--all) ;;
          --json) opts+=(--json) ;;
          --limite)
            case "${2:-}" in ''|*[!0-9]*|0*) usage; return ;; esac
            opts+=(--limit "$2"); shift ;;
          *) usage; return ;;
        esac
        shift
      done
      noyau_recent || return 1
      # Le compte de l'ordinateur : seulement s'il a été déclaré à la personne.
      case "$(host_trust)" in
        trusted) opts+=(--machine) ;;
        guest) ;;
        *) echo "Les conversations de cet ordinateur apparaîtront quand tu auras dit, dans le menu Baluchon, qu'il est à toi." >&2 ;;
      esac
      ccp_core conversations ${opts[@]+"${opts[@]}"} ;;
    reprendre) reprendre "$@" ;;
    barre) barre "$@" ;;
    completion)
      # La sortie est lue par le shell : rien d'autre ne doit y aller.
      case "$#:${1:-}" in 1:zsh|1:bash|1:fish|1:powershell) ;; *) usage; return ;; esac
      noyau_recent || return 1
      ccp_core completion "$1" ;;
    *) inconnue "$cmd" ;;
  esac
}

# Comment obtenir un noyau récent : « maj » ne renouvelle pas celui d'une couche.
conseil_maj() {
  if [ -n "${CC_LAYER_CORE:-}" ] && [ "${CORE:-}" = "$CC_LAYER_CORE" ]; then
    echo "relance la commande d'installation de Baluchon"
  else
    echo "tape baluchon maj"
  fi
}
# Pour les commandes de la 3.3.0 : un noyau plus ancien répondrait « commande inconnue ».
noyau_recent() {
  cc_ensure_core >/dev/null 2>&1 || { cc_warn "Noyau Baluchon indisponible."; return 1; }
  [ -z "${CC_CORE_33:-}" ] || return 0
  cc_warn "Baluchon doit être mis à jour pour cette commande : $(conseil_maj)."
  return 1
}

# Le compte d'un « lancer » sans nom. Le noyau tranche (CC_PROFILE, dossier, recommandé, défaut) et
# dit en une ligne lequel et pourquoi.
COMPTE_CHOISI=""
compte_sans_nom() {
  local choix="" note=""
  if [ -n "${CC_CORE_33:-}" ] && choix="$(ccp_core folder pick 2>/dev/null)"; then
    printf '%s\n' "$choix" | sed 1d | tr -d '\r' >&2
    COMPTE_CHOISI="$(printf '%s\n' "$choix" | head -n 1 | tr -d '\r')"
    [ -z "$COMPTE_CHOISI" ] || return 0
  fi
  # Sans noyau, ou avec un noyau plus ancien (même ordre qu'en 3.2.0) : les dossiers liés ne sont pas lus.
  COMPTE_CHOISI="${CC_PROFILE:-}"
  [ -n "$COMPTE_CHOISI" ] || [ -z "${CORE:-}" ] || COMPTE_CHOISI="$(ccp_core accounts best 2>/dev/null | tr -d '\r\n')"
  [ -n "$COMPTE_CHOISI" ] || COMPTE_CHOISI="$(cc_active_profile)"
  if [ -z "${CC_PROFILE:-}" ] && [ "$(accounts | wc -l | tr -d ' ')" = 1 ]; then COMPTE_CHOISI="$(accounts)"; fi
  if [ -z "${CORE:-}" ]; then note=" (noyau indisponible : les dossiers liés ne sont pas lus)"
  elif [ -f "$ROOT/config/.dossiers" ]; then note=" (dossiers liés non lus, mets Baluchon à jour : $(conseil_maj))"
  fi
  echo "Compte « $COMPTE_CHOISI »$note." >&2
}

# Le chemin commun des commandes qui ouvrent Claude, effacement chez un invité compris.
ouvrir_claude() {
  local cmd="$1" p="$2" rc=0
  shift 2
  cc_ensure_binary
  # Ctrl+C appartient à Claude ; ce script doit lui survivre pour effacer chez un invité.
  trap '' INT
  INVITE_COMPTE="$p"
  invite_armer
  launch "$cmd" "$p" "$@" || rc=$?
  # 5 : refus du noyau, ou Claude lui-même. invite_effacer convient aux deux : il garde un compte
  # ouvert ailleurs et efface sinon.
  [ "$rc" != 5 ] || echo "Ce compte est déjà ouvert dans une autre fenêtre." >&2
  # Sauf avec un noyau d'avant 3.3.0, qui ne sait pas compter les fenêtres : effacer après son refus
  # couperait la session de l'autre. Comme en 3.2.0, c'est elle qui effacera.
  if [ "$rc" = 5 ] && [ -n "${CORE:-}" ] && [ -z "${CC_CORE_33:-}" ]; then
    invite_desarmer
    return 5
  fi
  [ "$rc" != 90 ] || rc=1
  invite_effacer || [ "$rc" != 0 ] || rc=1
  return "$rc"
}

# ---------- la barre sous la conversation ----------
# Le noyau pose tout ; une barre déjà choisie par la personne demande son accord ici.
barre() {
  local action="${1:-}" p="${2:-}" oui="" sortie r=""
  [ "$#" -le 3 ] || { usage; return; }
  if [ "$action" = activer ] && [ "$p" = --oui ]; then p="${3:-}"; oui=1
  elif [ "$action" = activer ] && [ "${3:-}" = --oui ]; then oui=1
  elif [ "$#" -gt 2 ]; then usage; return
  fi
  case "$action" in ""|activer|retirer) ;; *) usage; return ;; esac
  [ -z "$p" ] || compte_connu "$p" || return 2
  noyau_recent || return 1
  case "$action" in
    "") ccp_core bar show ;;
    retirer) ccp_core bar off ${p:+"$p"} ;;
    activer)
      sortie="$(ccp_core bar on ${p:+"$p"})" || return
      [ "$(champ "$sortie" action)" = demander ] || return 0
      if [ -z "$oui" ]; then
        if [ ! -t 0 ] || [ ! -t 2 ]; then echo "Barre gardée. Ajoute --oui pour la remplacer." >&2; return 2; fi
        printf 'La remplacer ? « baluchon barre retirer » la remettra. [o/n] ' >&2
        read -r r || return 2
        case "$r" in o|O|oui|Oui|OUI) ;; *) echo "Barre gardée." >&2; return 0 ;; esac
      fi
      ccp_core bar on ${p:+"$p"} --replace >/dev/null ;;
  esac
}

# ---------- reprendre une conversation ----------
champ() { printf '%s\n' "$1" | awk -v k="$2" 'index($0, k "\t")==1 { sub(/^[^\t]*\t/, ""); sub(/\r$/, ""); print; exit }'; }
reprise_question() {
  case "$1" in
    copier) echo "Copier la conversation dans le compte « $2 » ?" ;;
    remplacer) echo "Remplacer la copie de « $2 » par la plus récente ? Non = reprendre la sienne." ;;
    remplacer-perte) echo "Remplacer la copie de « $2 » et perdre ses échanges ? Non = reprendre la sienne." ;;
    *) echo "Écraser le fichier incomplet du compte « $2 » ?" ;;
  esac
}
# Rendent 0 = oui, 1 = non, 2 = personne pour répondre, 3 = annulé.
reprise_au_clavier() {
  local r=""
  if [ ! -t 0 ] || [ ! -t 2 ]; then return 2; fi
  printf '%s [o/n] ' "$(reprise_question "$1" "$2")" >&2
  read -r r || return 3
  case "$r" in o|O|oui|Oui|OUI) return 0 ;; n|N|non|Non|NON) return 1 ;; *) return 3 ;; esac
}
reprise_au_menu() {
  local rc=0
  gum confirm "$(reprise_question "$1" "$2")" --default=false --affirmative "Oui" --negative "Non" --selected.background "$ORANGE" || rc=$?
  case "$rc" in 0|1) return "$rc" ;; *) return 3 ;; esac
}
# Une copie se fait en deux temps : le noyau la décrit et donne un code, « $1 » pose la question, puis le
# noyau revérifie et copie. Les autres arguments vont à « resume ». Pose REPRISE_COMPTE, _ID, _DOSSIER.
REPRISE_COMPTE=""; REPRISE_ID=""; REPRISE_DOSSIER=""
reprise_preparer() {
  local demander="$1" sortie accord r=0
  shift
  sortie="$(ccp_core resume "$@")" || return
  if [ "$(champ "$sortie" action)" = demander ]; then
    accord="$(champ "$sortie" accord)"
    "$demander" "$accord" "$(champ "$sortie" compte)" || r=$?
    case "$r:$accord" in
      0:*) sortie="$(ccp_core resume "$@" --accord "$accord")" || return
           [ "$(champ "$sortie" action)" = lancer ] || { echo "La conversation a changé entre-temps : recommence." >&2; return 1; } ;;
      1:remplacer|1:remplacer-perte) ;; # le compte garde sa version, et c'est elle qu'on reprend
      2:copier|2:remplacer) echo "Sans terminal pour répondre, rien n'est copié. Relance avec --oui pour accepter." >&2; return 2 ;;
      2:*) echo "Sans terminal pour répondre, rien n'est touché." >&2; return 2 ;;
      *) echo "Rien n'a été copié." >&2; return 1 ;;
    esac
  fi
  REPRISE_COMPTE="$(champ "$sortie" compte)"
  REPRISE_ID="$(champ "$sortie" id)"
  REPRISE_DOSSIER="$(champ "$sortie" dossier)"
  [ -n "$REPRISE_COMPTE" ] && [ -n "$REPRISE_ID" ] && [ -n "$REPRISE_DOSSIER" ]
}
reprendre() {
  local id="" compte="" oui="" args=() opts=()
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --avec) [ "$#" -ge 2 ] || { usage; return; }; compte="$2"; shift ;;
      --oui) oui=1 ;;
      --) shift; [ "$#" = 0 ] || args=("$@"); break ;;
      -*) usage; return ;;
      *) [ -z "$id" ] || { usage; return; }; id="$1" ;;
    esac
    shift
  done
  [ -z "$compte" ] || compte_connu "$compte" || return 2
  noyau_recent || return 1
  poste_demander || return 2
  [ -z "$id" ] || opts+=("$id")
  [ -z "$compte" ] || opts+=(--with "$compte")
  [ -z "$oui" ] || opts+=(--yes)
  [ "$(host_trust)" != trusted ] || opts+=(--machine)
  reprise_preparer reprise_au_clavier ${opts[@]+"${opts[@]}"} || return
  compte_connu "$REPRISE_COMPTE" || return 2
  cd "$REPRISE_DOSSIER" || { cc_warn "Impossible d'entrer dans le dossier de la conversation."; return 1; }
  ouvrir_claude lancer "$REPRISE_COMPTE" --resume "$REPRISE_ID" ${args[@]+"${args[@]}"}
}
# Les dix dernières, tous dossiers.
menu_reprendre() {
  local lignes choix ligne opts=(--menu) ids=() libelles=() i
  clear 2>/dev/null || true
  [ "$(host_trust)" != trusted ] || opts+=(--machine)
  lignes="$(ccp_core conversations "${opts[@]}" 2>/dev/null | tr -d '\r')"
  while IFS=$'\t' read -r i ligne; do
    [ -n "$ligne" ] || continue
    ids+=("$i"); libelles+=("$ligne")
  done <<< "$lignes"
  [ "${#ids[@]}" -gt 0 ] || { note "Aucune conversation à reprendre."; sleep 2; return 0; }
  choix="$(gum choose --header "Reprendre quelle conversation ?" --cursor "❯ " --cursor.foreground "$ORANGE" "${libelles[@]}" "←  Retour")" || return 0
  for i in "${!libelles[@]}"; do
    [ "${libelles[$i]}" = "$choix" ] || continue
    opts=("${ids[$i]}")
    [ "$(host_trust)" != trusted ] || opts+=(--machine)
    reprise_preparer reprise_au_menu "${opts[@]}" || { attendre_entree 4; return 0; }
    cc_saisie_muette
    gum style --foreground "$ORANGE" --bold --margin "1 0 1 3" "▶  Compte « $REPRISE_COMPTE » — autorisations : $(mode_lire) — reprise…"
    cc_vider_saisie
    ( cd "$REPRISE_DOSSIER" && launch profil "$REPRISE_COMPTE" --resume "$REPRISE_ID" )
    case "$?" in
      5) bad "Ce compte est déjà ouvert dans une autre fenêtre."; sleep 2 ;;
      90) attendre_entree 3 ;;
    esac
    return 0
  done
}
# Sous pipefail, grep -q fermerait le tube avant le dernier compte (SIGPIPE).
compte_connu() {
  valid_name "$1" && accounts | grep -xF -- "$1" >/dev/null && return 0
  { echo "Compte inconnu. Comptes disponibles dans Baluchon :"; accounts; } >&2
  return 2
}

if [ "$#" -gt 0 ]; then commande "$@"; exit $?; fi
if [ ! -t 0 ] && [ -z "${CC_TTY:-}" ] && [ "${BALUCHON_DEPUIS_LIEN:-}" != 1 ]; then
  echo "Le menu a besoin d'un terminal. Tape baluchon aide." >&2
  exit 3
fi
trap '' INT
cc_release_retag >/dev/null 2>&1 || true
cc_ensure_gum >/dev/null 2>&1 || true
GUMBIN="${CC_GUM:-$ROOT/tools/gum/$PLAT/gum$EXE}"

# ---------- préparation ----------
if [ ! -f "$GUMBIN" ]; then
  # Sans interface, le menu n'existe pas. WHY (3.1.7) : ce cas lançait Claude AUSSITÔT, sur une ligne qui ne disait ni
  # pourquoi ni quoi faire (capture d'un vrai PC client sous Windows : la personne se retrouvait dans Claude, sans menu
  # ni « Partir »). Désormais : la cause notée par cc_ensure_gum, la réparation, et Claude seulement si on le demande.
  # Sans terminal (essais, tâche détachée), RIEN n'est lancé : jamais Claude en silence.
  printf '\n  \033[33m⚠ Le menu de Baluchon ne peut pas s'"'"'ouvrir :\033[0m %s.\n' "$(cc_gum_raison_phrase)"
  printf "  Pour le réparer, relance l'installation de Baluchon (la même commande qu'à l'installation) : elle reprend l'interface.\n"
  printf "  Détail : %s\n\n" "$ROOT/logs/launch.log"
  printf "  Entrée : ouvrir Claude SANS le menu (compte par défaut).  q puis Entrée : quitter.  " >&2
  reponse=""
  if ! IFS= read -r reponse < "${CC_TTY:-/dev/tty}" 2>/dev/null; then
    printf '\n' >&2
    cc_log "menu sans interface gum, pas de terminal : Claude n'est pas lancé"
    exit 3
  fi
  case "$reponse" in q|Q|quitter) exit 0 ;; esac
  cc_log "menu sans interface gum : Claude lancé directement à la demande ($(cc_gum_raison))"
  cc_ensure_binary; cc_ensure_core >/dev/null 2>&1 || true
  if mode_absent && [ "$(mode_lire)" = demander ]; then mode_ecrire demander || exit 1; fi
  # Chez un invité, cette fenêtre efface aussi en sortant : une autre a pu lui laisser le compte.
  invite_armer
  rc=0; launch profil "$(cc_active_profile)" || rc=$?
  # Refus d'un noyau d'avant 3.3.0 : même règle que dans ouvrir_claude, l'autre fenêtre effacera.
  if [ "$rc" = 5 ] && [ -n "${CORE:-}" ] && [ -z "${CC_CORE_33:-}" ]; then invite_desarmer; fi
  exit "$rc"
fi
clear 2>/dev/null || true
cc_ensure_binary
cc_ensure_core 2>/dev/null || cc_log "mode dégradé : baluchon-core indisponible"
ask_host_trust
if [ -t 0 ] && mode_absent && [ "$(mode_lire)" = demander ]; then
  # Échap ne ferme pas le menu : le choix prudent est retenu, et il se change dans « Autorisations ».
  mode_choisir || mode_ecrire demander || true
fi
# Ordinateur de confiance : « baluchon » doit marcher dans un nouveau Terminal (voir cc_path_pose). Jamais chez un
# invité. Un échec d'écriture ne bloque rien : « Quitter » donne alors le chemin complet.
if [ "$(host_trust)" = trusted ]; then cc_path_pose || cc_log "PATH : réglage de la commande baluchon non écrit" 2>/dev/null || true; fi
invite_armer
probe_all

# ---------- boucle ----------
while true; do
  render
  items=()
  # « Partir » : en TÊTE sur un poste invité (c'est la sortie propre d'un ordinateur de passage),
  # sinon juste avant « Quitter ». Absente si ce dossier n'est pas une installation posée par l'installeur.
  leave_top=0; leave_bottom=0
  if can_leave; then
    if [ "$(host_trust)" = guest ]; then leave_top=1; else leave_bottom=1; fi
  fi
  [ "$leave_top" = 1 ] && items+=("$LEAVE_LABEL")
  # Les entrées d'une couche, en tête (avant les comptes du portable, qui restent le repli).
  local_item=""
  if [ "$(host_trust)" = trusted ] && [ -n "${CORE:-}" ]; then
    adresse="$(ccp_core accounts discover --machine 2>/dev/null | tr -d '\r\n')"
    [ -z "$adresse" ] || local_item="Ouvrir Claude avec le compte de cet ordinateur ($adresse)"
  fi
  ext_refresh
  while IFS= read -r l; do [ -n "$l" ] && items+=("$l"); done <<< "$(ext_labels)"
  if [ -z "$(accounts)" ]; then
    [ -z "$local_item" ] || items+=("$local_item")
    [ "$MACHINE_MISSING" -gt 0 ] && items+=("🔎  Retrouver mes comptes ($(nombre_comptes) sur cet ordinateur)")
    items+=("➕  Ajouter un compte" "🧰  Outils…" "⬆  Mettre à jour…")
  else
    best=""; [ -n "${CORE:-}" ] && best="$(ccp_core accounts best 2>/dev/null | tr -d '\r\n')"
    active="$(cc_active_profile)"
    [ -n "$best" ] && items+=("▶  Lancer le compte recommandé ($best)")
    [ -z "$local_item" ] || items+=("$local_item")
    # Seulement si ce compte EXISTE : sans fichier ACTIVE, cc_active_profile rend « 1 », et lancer
    # un compte absent en créait un vide (passe complète du menu, 01/12). Le nom doit être une entrée de
    # l'inventaire validé (accounts : ni vide, ni lien, ni nom réservé) : un ACTIVE vide désignait config/
    # lui-même, un ACTIVE vers un lien aurait fait écrire les réglages hors du portable (revue du 01/12).
    if [ -n "$active" ] && accounts | grep -xF -- "$active" >/dev/null \
       && { [ -z "$best" ] || [ "$best" != "$active" ]; }; then
      items+=("▶  Lancer le compte par défaut ($active)")
    fi
    items+=("↪  Lancer un autre compte")
    [ -z "${CC_CORE_33:-}" ] || items+=("$REPRENDRE_LABEL")
    items+=("👤  Comptes…" "🧰  Outils…" "🔄  Actualiser les statuts" "⬆  Mettre à jour…" "🗑  Tout déconnecter")
  fi
  items+=("Autorisations : $(mode_lire)")
  [ "$leave_bottom" = 1 ] && items+=("$LEAVE_LABEL")
  items+=("✕  Quitter")
  choice="$(gum choose --header "" --cursor "❯ " --cursor.foreground "$ORANGE" "${items[@]}")"; rc=$?
  if [ "$rc" -ne 0 ]; then if [ "$rc" -eq 130 ]; then continue; else break; fi; fi
  ext_id="$(ext_id_of "$choice")"
  if [ -n "$ext_id" ]; then ext_launch "$ext_id"; probe_background; continue; fi
  case "$choice" in
    "Ouvrir Claude avec le compte de cet ordinateur "*) menu_launch "$adresse" ici ;;
    "Autorisations : "*) mode_choisir ;;
    "$REPRENDRE_LABEL") menu_reprendre ;;
    *recommandé*)  menu_launch "$best" ;;
    *"par défaut"*) menu_launch "$active" ;;
    "↪"*)  sel="$(choose_account "Quel compte lancer ?")" && [ -n "$sel" ] && menu_launch "$sel" ;;
    "🔎"*) reindex ;;
    "➕"*) add_account ;;
    "👤"*) menu_accounts ;;
    "🧰"*) menu_tools ;;
    "🔄"*) probe_all; continue ;;
    "⬆"*)  menu_update ;;
    "🗑"*) do_wipe ;;
    "🚪"*) do_partir ;;
    "✕"*)  quit_wizard ;;
    *)     continue ;;
  esac
  probe_background
done
quit_wizard
