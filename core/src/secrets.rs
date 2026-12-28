//! Reconnaître une clé dans un réglage ou un fichier, pour ne JAMAIS la recopier.
//!
//! La règle penche toujours du même côté : un faux positif laisse un réglage de côté (et son nom
//! est dit), un faux négatif emporte une clé chez un autre compte. Ce qui est écrit en toutes
//! lettres, sans forme de clé ni mot qui l'annonce, reste indétectable.

/// Les débuts de clé publiés par leurs fournisseurs, avec la longueur minimale de la suite.
const PREFIXES: &[(&str, usize)] = &[
    ("sk-", 16),
    ("sk_live_", 10),
    ("sk_test_", 10),
    ("rk_live_", 10),
    ("whsec_", 10),
    ("ghp_", 20),
    ("gho_", 20),
    ("ghu_", 20),
    ("ghs_", 20),
    ("ghr_", 20),
    ("github_pat_", 20),
    ("glpat-", 16),
    ("xoxb-", 10),
    ("xoxp-", 10),
    ("xoxa-", 10),
    ("xoxs-", 10),
    ("xapp-", 10),
    ("AKIA", 16),
    ("ASIA", 16),
    ("AIza", 30),
    ("ya29.", 20),
    ("hf_", 30),
    ("npm_", 30),
    ("pypi-", 40),
    ("SG.", 20),
    ("shpat_", 20),
    ("lin_api_", 20),
    ("ntn_", 30),
    ("tvly-", 20),
    ("gsk_", 30),
    ("r8_", 30),
    ("dop_v1_", 40),
];

/// Des adresses qui SONT des clés : qui la connaît peut écrire dans le salon.
const ADDRESSES: &[&str] = &[
    "hooks.slack.com/services/",
    "discord.com/api/webhooks/",
    "discordapp.com/api/webhooks/",
    "webhook.office.com/",
    "api.telegram.org/bot",
];

/// Les mots qui annoncent une clé dans du texte (`mot = valeur`, `--mot valeur`).
const WORDS: &[&str] = &[
    "api_key",
    "api-key",
    "apikey",
    "secret",
    "password",
    "passwd",
    "mot de passe",
    "token",
    "authorization",
    "access_key",
    "accesskey",
    "private_key",
];

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn run_len(b: &[u8], from: usize, ok: impl Fn(u8) -> bool) -> usize {
    b[from.min(b.len())..]
        .iter()
        .take_while(|&&c| ok(c))
        .count()
}

fn letters_and_digits(b: &[u8]) -> bool {
    b.iter().any(u8::is_ascii_digit) && b.iter().any(u8::is_ascii_alphabetic)
}

fn find_all<'a>(hay: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    hay.match_indices(needle).map(|(i, _)| i)
}

/// Les formes qu'aucun texte ordinaire ne prend : valables aussi dans un fichier binaire.
fn shaped(s: &str) -> bool {
    let b = s.as_bytes();
    for &(prefix, min) in PREFIXES {
        for i in find_all(s, prefix) {
            // « task-… » ne contient pas la clé « sk-… ».
            if i > 0 && b[i - 1].is_ascii_alphanumeric() {
                continue;
            }
            let from = i + prefix.len();
            let n = run_len(b, from, |c| word_byte(c) || c == b'.');
            if n >= min && b[from..from + n].iter().any(u8::is_ascii_digit) {
                return true;
            }
        }
    }
    if find_all(s, "-----BEGIN").any(|i| {
        let end = (i + 80).min(b.len());
        b[i..end].windows(11).any(|w| w == b"PRIVATE KEY")
    }) {
        return true;
    }
    if ADDRESSES.iter().any(|a| s.contains(a)) {
        return true;
    }
    // JWT : deux blocs JSON en base64 séparés par un point.
    for i in find_all(s, "eyJ") {
        let n = run_len(b, i, word_byte);
        if n >= 10 && b[i + n..].starts_with(b".eyJ") {
            return true;
        }
    }
    // Jeton de robot Telegram : `123456789:AA…` (35 caractères).
    for i in find_all(s, ":") {
        let digits = b[..i]
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if (8..=12).contains(&digits) && run_len(b, i + 1, word_byte) == 35 {
            return true;
        }
    }
    // `https://nom:motdepasse@hôte`, ou `https://jeton@hôte`.
    for i in find_all(s, "://") {
        let rest = &s[i + 3..];
        let end = rest
            .find(|c: char| c.is_whitespace() || "/\"'?#`<>".contains(c))
            .unwrap_or(rest.len());
        let Some((user, _)) = rest[..end].rsplit_once('@') else {
            continue;
        };
        match user.split_once(':') {
            Some((_, pass)) if !pass.is_empty() && !pass.starts_with(['$', '{', '%', '*']) => {
                return true
            }
            None if user.len() >= 20 && letters_and_digits(user.as_bytes()) => return true,
            _ => {}
        }
    }
    false
}

/// Une valeur qui n'est ni une variable, ni un emplacement à remplir, ni un mot du protocole.
fn literal(v: &[u8]) -> bool {
    !v.is_empty()
        && !matches!(v[0], b'$' | b'<' | b'{' | b'%' | b'*')
        && ![
            &b"bearer"[..],
            b"basic",
            b"token",
            b"true",
            b"false",
            b"null",
            b"none",
        ]
        .iter()
        .any(|w| v.eq_ignore_ascii_case(w))
}

/// Une valeur écrite en clair derrière un mot qui l'annonce. `strict` (les réglages) : un mot de
/// passe sans chiffre compte aussi ; dans un fichier de texte, il ferait écarter la prose.
fn announced(s: &str, strict: bool) -> bool {
    // `to_ascii_lowercase` garde les positions : on lit la valeur dans le texte d'origine.
    let low = s.to_ascii_lowercase();
    let b = s.as_bytes();
    let skip = |mut i: usize, set: &[u8]| {
        while i < b.len() && set.contains(&b[i]) {
            i += 1;
        }
        i
    };
    for word in WORDS {
        for i in find_all(&low, word) {
            let start = b[..i].iter().rposition(|&c| !word_byte(c));
            let flag = b.get(start.map_or(0, |p| p + 1)) == Some(&b'-');
            let mut j = i + word.len();
            j += run_len(b, j, word_byte);
            // Le guillemet qui ferme un nom : `"password": "…"`.
            if matches!(b.get(j), Some(b'"' | b'\'')) {
                j += 1;
            }
            let after = skip(j, b" \t");
            let value = if matches!(b.get(after), Some(b':' | b'=')) {
                skip(after + 1, b" \t=>")
            } else if flag && after > j {
                after
            } else {
                continue;
            };
            let quote = b.get(value).copied().filter(|c| matches!(c, b'"' | b'\''));
            let hit = match quote {
                Some(q) => {
                    let from = value + 1;
                    let n = run_len(b, from, |c| c != q && !c.is_ascii_whitespace());
                    let v = &b[from..from + n];
                    b.get(from + n) == Some(&q)
                        && literal(v)
                        && if strict {
                            n >= 4
                        } else {
                            n >= 6 && letters_and_digits(v)
                        }
                }
                None => {
                    let n = run_len(b, value, |c| word_byte(c) || b"+/=".contains(&c));
                    let v = &b[value..value + n];
                    literal(v)
                        // Un chemin ou l'option suivante ne sont pas une valeur ; `MAX_TOKENS=4096`
                        // est un compteur.
                        && v[0] != b'/'
                        && if strict {
                            let counter = low.as_bytes().get(i + word.len()) == Some(&b's')
                                && v.iter().all(u8::is_ascii_digit);
                            n >= 4 && v[0] != b'-' && !counter
                        } else {
                            n >= 8 && letters_and_digits(v)
                        }
                        // `token = lire_v2(…)` ou `cle = conf.v2` désignent une clé sans l'écrire.
                        && !matches!(b.get(value + n), Some(b'(' | b'[' | b'.'))
                }
            };
            if hit {
                return true;
            }
        }
    }
    // `Bearer xxx`, `Basic xxx`.
    for scheme in ["bearer ", "basic "] {
        for i in find_all(&low, scheme) {
            let from = skip(i + scheme.len(), b" ");
            let n = run_len(b, from, |c| word_byte(c) || b"+/=.".contains(&c));
            if n >= 12 && b[from..from + n].iter().any(u8::is_ascii_digit) {
                return true;
            }
        }
    }
    // `curl -u nom:motdepasse`.
    if low.contains("curl") {
        for flag in [" -u ", " --user "] {
            for i in find_all(&low, flag) {
                let value = s[i + flag.len()..]
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .trim_matches(['"', '\'']);
                if let Some((_, pass)) = value.split_once(':') {
                    if !pass.is_empty() && !pass.starts_with(['$', '{']) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Les façons d'écrire un mot de passe dans une commande sans qu'un mot de `WORDS` l'annonce :
/// `SMTP_PASS=…`, `sshpass -p …`.
fn in_command(s: &str) -> bool {
    let assigned = s.split(char::is_whitespace).any(|part| {
        let part = part.trim_start_matches(['(', '"', '\'', ';']);
        part.split_once('=').is_some_and(|(name, value)| {
            let value = value.trim_matches(['"', '\'', ')', ';']);
            let name = name.rsplit('(').next().unwrap_or(name);
            secret_name(name)
                && value.len() >= 4
                && !value.starts_with(['/', '~'])
                && literal(value.as_bytes())
        })
    });
    let sshpass = s.contains("sshpass")
        && s.match_indices(" -p").any(|(i, f)| {
            let value = s[i + f.len()..]
                .trim_start()
                .trim_start_matches(['"', '\'']);
            literal(value.as_bytes())
        });
    assigned || sshpass
}

/// Une clé dans un texte.
pub fn in_text(s: &str) -> bool {
    shaped(s) || announced(s, false)
}

/// Une clé dans un fichier, texte ou non.
pub fn in_bytes(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    if !bytes.contains(&0) {
        return in_text(&text);
    }
    // UTF-16 (les scripts Windows) : sans ses zéros, l'ASCII redevient lisible. Un vrai binaire
    // n'est jugé que sur les formes, sinon ses chaînes internes le feraient tous écarter.
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let narrow: Vec<u8> = bytes.iter().copied().filter(|&c| c != 0).collect();
        return in_text(&String::from_utf8_lossy(&narrow));
    }
    shaped(&text)
}

/// Une clé dans une valeur de `settings.json` : les formes, plus toute longue suite au hasard.
pub fn in_setting(s: &str) -> bool {
    in_text(s)
        || announced(s, true)
        || in_command(s)
        || s.split(|c: char| !(c.is_ascii_alphanumeric() || "_-+=".contains(c)))
            .any(|w| {
                let b = w.as_bytes();
                (b.len() >= 32
                    && b.iter().any(u8::is_ascii_lowercase)
                    && b.iter().any(u8::is_ascii_uppercase)
                    && b.iter().any(u8::is_ascii_digit))
                    || (b.len() >= 32 && b.iter().all(u8::is_ascii_hexdigit))
            })
}

/// Le nom d'un champ annonce-t-il une clé ? `apiKeyHelper`, `MY_TOKEN`, `X-Api-Key`.
pub fn secret_name(name: &str) -> bool {
    let mut parts: Vec<String> = vec![String::new()];
    let mut lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            parts.push(String::new());
            lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && lower {
            parts.push(String::new());
        }
        lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        parts
            .last_mut()
            .expect("au moins une partie")
            .push(c.to_ascii_lowercase());
    }
    let has = |list: &[&str]| parts.iter().any(|p| list.contains(&p.as_str()));
    has(&[
        "token",
        "secret",
        "password",
        "passwd",
        "pass",
        "pwd",
        "credential",
        "credentials",
        "authorization",
        "cookie",
        "apikey",
        "bearer",
        "auth",
        "pat",
        "pin",
        "passphrase",
    ]) || (has(&["key"]) && has(&["api", "access", "private", "client", "ssh"]))
}
