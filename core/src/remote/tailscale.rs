//! Le chemin direct vers le Mac quand Tailscale est déjà là : même ssh, mêmes clés d'hôte, sans
//! le tunnel Cloudflare.
//!
//! Baluchon n'installe rien, ne se connecte à rien et ne cherche pas Tailscale : il essaie
//! l'adresse que la personne a écrite (`tailscale = …` dans `config/remote.conf`), et sans
//! réponse il fait exactement comme avant.
//!
//! **La clé d'hôte attendue est la même.** `HostKeyAlias` fait chercher à ssh la ligne
//! `known_hosts` du nom public, quelle que soit l'adresse jointe, et la vérification reste
//! stricte : une autre machine à cette adresse est refusée.

use super::conf::{self, Trust};
use super::connect::{Common, Prepared};
use crate::root::Root;
use std::ffi::OsString;
use std::io::Read;
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Au-delà, on ne fait pas attendre : le tunnel Cloudflare prend le relais.
const WAIT: Duration = Duration::from_millis(400);

/// Un nom ou une adresse : il finit dans la destination de ssh.
pub fn valid_address(a: &str) -> bool {
    conf::valid_host(a) || a.parse::<IpAddr>().is_ok()
}

/// Un serveur ssh répond-il, résolution du nom comprise, dans le délai ? Un port ouvert qui ne
/// dit rien ne compte pas : ssh y resterait accroché.
pub fn answers(address: &str, port: u16) -> bool {
    let (tx, rx) = mpsc::channel();
    let address = address.to_string();
    // Dans un fil à part : la résolution d'un nom n'a pas de délai réglable.
    std::thread::spawn(move || {
        let _ = tx.send(banner(&address, port, Instant::now() + WAIT));
    });
    rx.recv_timeout(WAIT).unwrap_or(false)
}

fn banner(address: &str, port: u16, end: Instant) -> bool {
    let left = || {
        end.checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    };
    let Ok(list) = (address, port).to_socket_addrs() else {
        return false;
    };
    for a in list.take(4) {
        let Some(d) = left() else { return false };
        let Ok(mut s) = TcpStream::connect_timeout(&a, d) else {
            continue;
        };
        let Some(d) = left() else { return false };
        let mut head = [0u8; 4];
        return s.set_read_timeout(Some(d)).is_ok()
            && s.read_exact(&mut head).is_ok()
            && &head == b"SSH-";
    }
    false
}

/// Les mêmes options, sans le proxy : clé cherchée sous le nom public, et jamais apprise par ce
/// chemin.
pub fn direct_options(options: &[OsString], alias: &str) -> Vec<OsString> {
    let mut out: Vec<OsString> = Vec::new();
    let mut i = 0;
    while i < options.len() {
        let value = options.get(i + 1).map(|v| v.to_string_lossy());
        if options[i] == "-o" {
            match value.as_deref() {
                Some(v) if v.starts_with("ProxyCommand=") => {
                    i += 2;
                    continue;
                }
                Some(v) if v.starts_with("StrictHostKeyChecking=") => {
                    out.push("-o".into());
                    out.push("StrictHostKeyChecking=yes".into());
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(options[i].clone());
        i += 1;
    }
    // ssh compare l'alias tel quel à des noms mis en minuscules.
    for o in [
        format!("HostKeyAlias={}", alias.to_ascii_lowercase()),
        "ConnectTimeout=10".to_string(),
    ] {
        out.push("-o".into());
        out.push(o.into());
    }
    out
}

/// Le port interrogé. Les constructions d'essai peuvent viser un faux serveur ; la version
/// livrée, non.
fn port() -> u16 {
    let fake = cfg!(debug_assertions)
        .then(|| std::env::var("CCP_TAILSCALE_PORT").ok()?.parse().ok())
        .flatten();
    fake.unwrap_or(22)
}

/// Choisit le chemin, et le dit. Ne fait rien, sans un mot, si la clé `tailscale` est absente ou
/// sur un poste invité.
///
/// Restent sur Cloudflare : `--forget` (poste de quelqu'un d'autre), `--identity` (la clé des
/// agents n'est admise que depuis le Mac lui-même, ce que donne le tunnel et pas Tailscale), et
/// la première connexion à une clé pas encore vérifiée.
pub fn route(
    root: &Root,
    address: Option<&str>,
    common: &Common,
    forget: bool,
    prepared: &mut Prepared,
) {
    let Some(address) = address else { return };
    // Nom de la machine illisible : on ne sait pas si elle est à un invité.
    let guest = conf::local_hostname()
        .map(|h| conf::read_trust(root, &h) == Trust::Guest)
        .unwrap_or(true);
    if guest {
        return;
    }
    let unverified = common.accept_new_host_key && prepared.target.pin.is_none();
    if !valid_address(address) {
        eprintln!("baluchon-core : « tailscale » de config/remote.conf n'est ni un nom ni une adresse : ignoré.");
    } else if !forget && common.identity.is_none() && !unverified && answers(address, port()) {
        prepared.options = direct_options(&prepared.options, &prepared.target.host);
        prepared.via = Some(address.to_string());
        eprintln!("Chemin : Tailscale");
        return;
    }
    eprintln!("Chemin : Cloudflare");
}
