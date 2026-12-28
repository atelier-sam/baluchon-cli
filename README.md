# Baluchon

*Lanceur portable pour Claude Code.* [English version](./README.en.md)

Baluchon met le Claude Code officiel (le binaire natif d'Anthropic) dans un **menu de
terminal** : plusieurs comptes, **statut réel, forfait et quota 5 h / 7 j de chaque compte
dès l'accueil**, lancement du compte qui a le plus de marge, autorisations au choix.
Pour Windows, il ajoute l'installation de logiciels à cocher (Office par version,
LibreOffice, Chrome, Firefox, WinRAR…) et un accès à tes sessions tmux d'un Mac, depuis un
autre PC. Windows · macOS · Linux.

Baluchon n'est pas un produit d'Anthropic et n'est pas affilié à Anthropic. « Claude » et
« Claude Code » sont des marques d'Anthropic ; ici elles ne servent qu'à dire ce que le
lanceur lance.

## Installer

**macOS / Linux**
```sh
curl -fsSL https://raw.githubusercontent.com/atelier-sam/baluchon-cli/main/install.sh | bash
```

**Windows** (PowerShell)
```powershell
irm https://raw.githubusercontent.com/atelier-sam/baluchon-cli/main/install.ps1 | iex
```

Puis : `baluchon` (menu) — `baluchon1` (2e compte). `ccp` et `ccp1` restent des alias.

Le même lien sert à tout. Rejoué sur une installation déjà à jour (même release signée,
tous les fichiers intacts), l'installeur ne télécharge rien : il le dit, remet les commandes
si elles manquent et s'arrête. Avec `BALUCHON_OUVRIR_MENU=1`, il ouvre ensuite le menu
(sur le terminal, jamais sur son propre flux) :

```sh
curl -fsSL https://raw.githubusercontent.com/atelier-sam/baluchon-cli/main/install.sh | BALUCHON_OUVRIR_MENU=1 bash
```

Sans terminal, il ne fait pas d'erreur : il dit la commande à taper.

Tout vient de la **dernière release signée** du dépôt : `SHA256SUMS` est signé
(`ssh-keygen -Y`, clé `baluchon-release`), chaque fichier est vérifié avant d'être posé,
le binaire Claude est vérifié contre le manifest officiel d'Anthropic, `gum`, Git
portable et `cloudflared` contre des empreintes épinglées. Une seule vérification
ratée **arrête** l'installation.

Tout s'installe dans `~/.baluchon` (sessions comprises).

## Commandes

Tape `baluchon` pour ouvrir le menu. Les mêmes commandes fonctionnent avec `ccp`,
`baluchon1` et `ccp1`. Les deux derniers privilégient le compte `2`.

| Commande | Effet |
|---|---|
| `baluchon lancer [compte]` | Ouvre ce compte. Sans compte : celui du dossier, sinon le recommandé, sinon le compte par défaut, et dit lequel. |
| `baluchon ici` | Utilise la session Claude de cet ordinateur. Confirme d’abord dans le menu que le poste est à toi. |
| `baluchon comptes [--json]` | Affiche le statut, le forfait et les quotas. |
| `baluchon dossier` | Dit le compte du dossier courant et d’où il vient. |
| `baluchon dossier <compte>` | Lie ce dossier et ses sous-dossiers à un compte. `dossier oublier` retire le lien, `dossier --liste` les montre tous. |
| `baluchon conversations [--tout] [--json] [--limite N]` | Les conversations de ce dossier, tous comptes confondus (`--tout` : tous les dossiers) ; les 50 plus récentes, ou N avec `--limite`. |
| `baluchon reprendre [identifiant] [--avec compte] [--oui]` | Reprend une conversation (sans identifiant : la plus récente du dossier). |
| `baluchon reglages copier <de> <vers> [--oui]` | Copie les réglages d’un compte dans un autre, sans aucune connexion ni clé. |
| `baluchon barre [activer\|retirer] [compte]` | Sous la conversation : le compte et ses quotas sur 5 h et 7 jours. |
| `baluchon completion <zsh\|bash\|fish\|powershell>` | Écrit le script de la touche Tab ; rien n’est modifié chez toi. |
| `baluchon mode` | Affiche les autorisations en vigueur. |
| `baluchon maj` | Met à jour Baluchon, puis la version stable de Claude. |
| `baluchon diagnostic` | Vérifie les comptes avec Claude. |
| `baluchon aide` ou `baluchon version` | Fonctionne hors ligne, comme `-h`, `--help`, `-V` et `--version`. |

Après `lancer` ou `ici`, sépare les arguments de Claude avec `--`, par exemple
`baluchon lancer travail -- -p "Résume ce dossier"`. La commande rend le code de sortie de Claude.

Sur l’ordinateur de quelqu’un d’autre, `lancer` efface la connexion du compte utilisé dès que la
dernière fenêtre de ce compte se ferme. Plusieurs fenêtres peuvent utiliser le même compte en même temps.

Reprendre une conversation avec un autre compte la copie dans ce compte, après ton accord ; l’original
reste, et le premier message coûte plus cher. Le compte de l’ordinateur apparaît (« cet ordinateur »)
seulement sur ton propre poste, et Baluchon n’y écrit jamais. Claude efface lui-même ses conversations
après 30 jours.

`reglages copier` reprend les réglages, les consignes (`CLAUDE.md`), les compétences, les agents, les
commandes et les extensions. Il montre d’abord ce qui change et ce qui s’exécutera sous l’autre
compte, puis demande ; l’ancien est gardé dans `.baluchon-reglages-avant`. Les connexions, les
conversations et les clés écrites dans un réglage ne sont pas copiées : leur nom est affiché, à toi de
les remettre. Un mot de passe écrit dans une phrase, sans forme reconnaissable, ne peut pas être
détecté. Chez toi, `baluchon reglages copier ordinateur travail` part des réglages de l’ordinateur.

`baluchon barre activer` affiche sous la conversation de Claude le compte et ses quotas (abonnements
Pro et Max, après la première réponse ; sinon le dernier relevé de Baluchon, avec son heure). Une
barre que tu avais déjà n’est remplacée qu’avec ton accord, et `barre retirer` la remet.

Pour compléter les commandes et les noms de comptes avec la touche Tab, ajoute au fichier de ton
shell la ligne qui lui va : `source <(baluchon completion zsh)` (`~/.zshrc`),
`eval "$(baluchon completion bash)"` (`~/.bashrc`), `baluchon completion fish | source`
(`config.fish`) ou `baluchon completion powershell | Out-String | Invoke-Expression` (`$PROFILE`).

## Autorisations

Dans le menu, choisis **Autorisations** ou tape l’une de ces commandes.

- `baluchon mode demander` laisse Claude te demander l’autorisation avant d’agir.
- `baluchon mode auto` laisse Claude évaluer les actions automatiquement.
- `baluchon mode libre` désactive les demandes d’autorisation. Réserve-le à un environnement isolé.

Le premier menu propose **Demander avant d’agir**. Sans choix enregistré, une commande
directe utilise `demander`. Si Baluchon contient déjà un compte ou une couche, il conserve
`libre` par défaut. Les entrées propres à une couche gardent leurs autorisations.

## Désinstaller

Depuis le menu (macOS, Linux, Windows) : **« 🚪 Partir : tout effacer et désinstaller »**, avec une
confirmation (« Non, annuler » par défaut). Le menu efface les sessions, lance le
désinstalleur vérifié, puis **relit le disque** : il n'annonce « Rien ne reste sur cet
ordinateur » que si le dossier, les commandes, les items du Trousseau et les jetons Access
sont vraiment partis ; sinon il liste ce qui reste. Sur un poste invité, « Partir » est en
tête du menu. Sous Windows, les outils Git de Baluchon (qui font tourner le menu) partent à la
fermeture du menu, et c'est à ce moment que « Rien ne reste » s'affiche.

Ou sans menu :

```sh
curl -fsSL https://raw.githubusercontent.com/atelier-sam/baluchon-cli/main/uninstall.sh | bash
```

Supprime le dossier, les commandes `baluchon`, `baluchon1`, `ccp` et `ccp1` (seulement si
elles lancent ce dossier), l'item du Trousseau macOS de chaque profil de Baluchon et les
jetons Cloudflare Access laissés par la liaison avec un Mac. L'item « Claude
Code-credentials » sans suffixe, celui de ton Claude Code habituel, n'est jamais touché.
Pour effacer seulement tes comptes : dans le menu, « Tout déconnecter ».

Garde-fou : la désinstallation n'efface qu'un dossier qui porte le marqueur
`.baluchon-install` (posé par l'installeur) et refuse `/`, ton domicile et tout dossier qui le
contient, après résolution des liens et des `.` / `..`. Une installation d'avant ce marqueur :
réinstalle, ou crée le marqueur toi-même (le message de refus donne la commande).

## Ce que fait le menu

- **Accueil** : un tableau par compte — email, forfait (Max x20 / x5 / Pro),
  quota 5 h et 7 jours, reprise, état (`valide`, `En veille`, `à reconnecter`,
  `limité`…).
- **Ajouter un compte** : une connexion navigateur, faite par `claude` lui-même. Baluchon ne
  te demande jamais un jeton, n'en reçoit aucun et n'en range aucun.
- **Retrouver mes comptes** : retrouve les logins Claude déjà présents sur l'ordinateur
  et les reconnecte proprement dans Baluchon (une connexion navigateur par compte ;
  on ne copie jamais d'identifiants, une copie se fait révoquer). L'email connecté est
  vérifié.
- **Lancer le compte recommandé** (marge restante × forfait) ou un autre, même s'il est
  déjà ouvert dans une autre fenêtre.
- **Reprendre une conversation** : les dix dernières, tous dossiers, et Claude s'ouvre dans
  le bon dossier.
- **Outils** — Windows : logiciels à cocher (winget, silencieux), avec des packs pour
  démarrer (« Essentiels d'un PC neuf », la suite ArtCraft…) qui pré-cochent la liste, Microsoft Office au
  choix (365, LTSC 2024/2021, Famille…) en français, sans clé (« non activé ») ; partager
  ce PC avec les sessions de ton Mac (temporaire). Partout : te connecter à tes sessions
  tmux sur un Mac que tu as configuré (tunnel Cloudflare + code e-mail, puis mot de passe du
  Mac — rien d'installé sur le PC). macOS : configurer ce Mac comme poste distant.
- **Mise à jour** de Claude (stable / dernière) avec retour arrière, et de Baluchon.
- **Poste invité** : à la 1re ouverture, « cet ordinateur est-il à toi ? » ; si non,
  toutes les connexions sont effacées en quittant.

## Pourquoi un compte est « En veille »

Baluchon affiche le quota d'un compte en lisant **en lecture seule** le jeton que
`claude` a rangé pour ce compte, et en l'envoyant aux seuls points d'accès officiels
d'Anthropic. Il ne renouvelle jamais ce jeton, ne le copie pas, ne le stocke nulle part
d'autre : le renouveler est le travail de `claude`.

Un jeton d'accès vit environ 8 heures. Si tu n'as pas lancé un compte depuis plus longtemps,
son jeton a expiré ; Baluchon l'affiche **« En veille »** (le compte n'est pas cassé) et
ne peut pas lire son quota. Dès que tu lances ce compte, Claude renouvelle sa session, et le
quota réapparaît à l'accueil suivant.

## Sécurité

Aucun secret dans ce dépôt ni dans les releases. Les sessions vivent sur la machine :
Trousseau macOS (un item par profil, jamais celui de ton Claude Code normal) ou
`~/.baluchon/config/<compte>/` ailleurs. Quota et forfait sont lus via les endpoints OAuth
officiels avec le jeton du compte, en lecture seule. Une garde de release
(`scripts/garde-lecture-seule.sh`) refuse de livrer un binaire qui saurait écrire ou
renouveler un identifiant.

## Détails techniques

Voir [`TECHNICAL.md`](./TECHNICAL.md) : architecture, comptes et Trousseau, couches
optionnelles, versionnage, release.

## Licence

[MIT](./LICENSE).
