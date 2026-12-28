//! La touche Tab : un script par shell, écrit sur la sortie standard. Rien n'est posé chez la
//! personne ; c'est elle qui ajoute la ligne que l'aide lui donne.
//!
//! Les quatre scripts lisent la MÊME table (`RULES`). La position est l'indice du mot en cours
//! après le nom de la commande : 1 pour « lancer », 2 pour le compte qui suit.

use clap::ValueEnum;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Shell {
    Zsh,
    Bash,
    Fish,
    Powershell,
}

const NAMES: [&str; 4] = ["baluchon", "ccp", "baluchon1", "ccp1"];
const COMMANDS: &str = "lancer ici comptes dossier conversations reprendre reglages barre \
                        completion mode maj diagnostic aide version";
/// Dans une liste de mots : les noms de comptes, relus à chaque appui.
const ACCOUNTS: &str = "@";

/// `(commande, position ou « * », mots proposés)` ; la première ligne qui convient gagne.
const RULES: &[(&str, &str, &str)] = &[
    ("lancer", "2", "@"),
    ("comptes", "*", "--json"),
    ("dossier", "2", "@ oublier --liste"),
    ("conversations", "*", "--tout --json --limite"),
    ("reprendre", "*", "--avec --oui"),
    ("reglages", "2", "copier"),
    ("reglages", "3", "@ ordinateur"),
    ("reglages", "4", "@"),
    ("reglages", "*", "--oui"),
    ("barre", "2", "activer retirer"),
    ("barre", "3", "@"),
    ("barre", "*", "--oui"),
    ("completion", "2", "zsh bash fish powershell"),
    ("mode", "2", "demander auto libre"),
];

/// Entre apostrophes pour zsh, bash et fish.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Les bras d'un `case` de sh (bash et zsh).
fn sh_cases(assign: &str) -> String {
    RULES
        .iter()
        .map(|(c, at, words)| format!("      {c}:{at}) {assign}'{words}' ;;\n"))
        .collect()
}

fn zsh(root: &str) -> String {
    let names = NAMES.join(" ");
    format!(
        r#"#compdef {names}
# Baluchon : completion zsh.
(( $+functions[compdef] )) || {{ autoload -Uz compinit && compinit }}
_baluchon() {{
  local i=$(( CURRENT - 1 )) mots
  local -a liste comptes
  local n
  if (( i == 1 )); then
    mots='{COMMANDS}'
  elif [[ $words[CURRENT-1] == --avec ]]; then
    mots='{ACCOUNTS}'
  else
    case "$words[2]:$i" in
{cases}    esac
  fi
  liste=(${{=mots}})
  if (( ${{liste[(Ie){ACCOUNTS}]}} )); then
    comptes=({root}/config/*(N/:t))
    liste=(${{liste:#{ACCOUNTS}}})
    for n in "${{comptes[@]}}"; do
      [[ $n != *[^a-zA-Z0-9_-]* && ${{n:l}} != remote ]] && liste+=("$n")
    done
  fi
  compadd -a liste
}}
compdef _baluchon {names}
"#,
        cases = sh_cases("mots="),
        root = quote(root),
    )
}

fn bash(root: &str) -> String {
    let names = NAMES.join(" ");
    format!(
        r#"# Baluchon : completion bash.
_baluchon() {{
  local cur=${{COMP_WORDS[COMP_CWORD]}} mots="" m d q
  local -a liste
  COMPREPLY=()
  if [ "$COMP_CWORD" = 1 ]; then
    mots='{COMMANDS}'
  elif [ "${{COMP_WORDS[COMP_CWORD-1]}}" = --avec ]; then
    mots='{ACCOUNTS}'
  else
    case "${{COMP_WORDS[1]}}:$COMP_CWORD" in
{cases}    esac
  fi
  for m in $mots; do
    if [ "$m" = '{ACCOUNTS}' ]; then
      for d in {root}/config/*/; do
        [ -d "$d" ] && [ ! -L "${{d%/}}" ] || continue
        d=${{d%/}}; d=${{d##*/}}
        case "$d" in *[!a-zA-Z0-9_-]*|[rR][eE][mM][oO][tT][eE]) continue ;; esac
        liste[${{#liste[@]}}]=$d
      done
    else
      liste[${{#liste[@]}}]=$m
    fi
  done
  [ "${{#liste[@]}}" -gt 0 ] || return 0
  for m in "${{liste[@]}}"; do
    case "$m" in "$cur"*)
      printf -v q '%q' "$m"
      COMPREPLY[${{#COMPREPLY[@]}}]=$q ;;
    esac
  done
}}
complete -F _baluchon {names}
"#,
        cases = sh_cases("mots="),
        root = quote(root),
    )
}

fn fish(root: &str) -> String {
    let cases: String = RULES
        .iter()
        .map(|(c, at, words)| format!("        case '{c}:{at}'\n            set mots '{words}'\n"))
        .collect();
    let root = format!("'{}'", root.replace('\\', r"\\").replace('\'', r"\'"));
    let register: String = NAMES
        .iter()
        .map(|n| format!("complete -c {n} -f -a '(__baluchon_mots)'\n"))
        .collect();
    format!(
        r#"# Baluchon : completion fish.
function __baluchon_mots
    set -l avant (commandline -opc)
    set -l i (count $avant)
    set -l mots ''
    if test $i -eq 1
        set mots '{COMMANDS}'
    else if test "$avant[-1]" = --avec
        set mots '{ACCOUNTS}'
    else
        switch "$avant[2]:$i"
{cases}        end
    end
    for m in (string split -n ' ' -- $mots)
        if test $m = '{ACCOUNTS}'
            for d in {root}/config/*/
                set -l n (string replace -r '.*/' '' -- (string trim -r -c / -- $d))
                test -L (string trim -r -c / -- "$d"); and continue
                string match -qr '^[a-zA-Z0-9_-]+\z' -- "$n"; or continue
                string match -iq remote -- "$n"; or printf '%s\n' "$n"
            end
        else
            echo $m
        end
    end
end
{register}"#
    )
}

fn powershell(root: &str) -> String {
    let names = NAMES.join(", ");
    // En codes de caractères : le script traverse un tube dont l'encodage abîme les accents.
    let root = root
        .encode_utf16()
        .map(|u| u.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let cases: String = RULES
        .iter()
        .map(|(c, at, words)| {
            let at = if *at == "*" { "*" } else { at };
            format!("            '{c}:{at}' {{ '{words}'; break }}\n")
        })
        .collect();
    format!(
        r#"# Baluchon : completion PowerShell.
Register-ArgumentCompleter -Native -CommandName {names} -ScriptBlock {{
    param($mot, $ligne, $curseur)
    $avant = @($ligne.CommandElements | Where-Object {{ $_.Extent.EndOffset -lt $curseur }} | ForEach-Object {{ $_.ToString() }})
    $i = $avant.Count
    $mots = if ($i -eq 1) {{ '{COMMANDS}' }}
    elseif ($avant[$i - 1] -eq '--avec') {{ '{ACCOUNTS}' }}
    else {{
        switch -Wildcard ("$($avant[1]):$i") {{
{cases}        }}
    }}
    $liste = foreach ($m in ("$mots" -split ' ' | Where-Object {{ $_ }})) {{
        if ($m -eq '{ACCOUNTS}') {{
            $racine = -join [char[]]@({root})
            Get-ChildItem -LiteralPath (Join-Path $racine 'config') -Directory -ErrorAction SilentlyContinue |
                Where-Object {{ -not ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) -and $_.Name -cmatch '^[a-zA-Z0-9_-]+\z' -and $_.Name -ne 'remote' }} |
                ForEach-Object {{ $_.Name }}
        }} else {{ $m }}
    }}
    $liste | Where-Object {{ $_ -like "$mot*" }} | ForEach-Object {{
        $v = if ($_ -match "[^\w.-]") {{ "'" + $_.Replace("'", "''") + "'" }} else {{ $_ }}
        [System.Management.Automation.CompletionResult]::new($v, $_, 'ParameterValue', $_)
    }}
}}
"#
    )
}

/// `root` : le dossier de Baluchon, barres obliques.
pub fn script(shell: Shell, root: &str) -> String {
    match shell {
        Shell::Zsh => zsh(root),
        Shell::Bash => bash(root),
        Shell::Fish => fish(root),
        Shell::Powershell => powershell(root),
    }
}
