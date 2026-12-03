//! VPN: whether a tunnel is up, and the public IP and country traffic leaves from through it.
//!
//! A tunnel is a network interface named like one (WireGuard, OpenVPN, IPsec, PPP, the big
//! providers' own) holding an IPv4 address. macOS keeps idle `utun` interfaces for its own use;
//! those hold only IPv6 link-local addresses, so the IPv4 rule leaves them out. Mesh networks
//! (Tailscale, ZeroTier) are no VPN here: traffic leaves from the usual IP. On macOS Tailscale
//! is a `utun` too, so there a `utun` holding only 100.64/10 addresses (Tailscale's) is left out.
//!
//! The exit comes from the user's own lookup service when one is set (Settings, `vpn_lookup`),
//! else, or when it fails, from ipinfo.io.

use std::time::{Duration, Instant};

/// Where the tunnel exits, as a geolocation service sees the connection.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Exit {
    pub ip: String,
    pub country: String,
    /// ISO 3166-1 alpha-2, upper case.
    pub code: String,
}

impl Exit {
    /// The live activity's text: country code and IP.
    pub fn label(&self) -> String {
        match (self.code.is_empty(), self.ip.is_empty()) {
            (_, true) => "VPN".into(),
            (true, false) => self.ip.clone(),
            (false, false) => format!("{} {}", self.code, self.ip),
        }
    }
}

/// Name parts of tunnel interfaces across the three OSes (Windows shows adapter names).
const TUNNEL: [&str; 12] = ["tun", "utun", "tap", "wg", "ppp", "ipsec", "vpn", "wireguard", "wintun", "nordlynx", "proton", "mullvad"];

/// An interface called `name` holding the IPv4 addresses `v4` is a VPN tunnel.
pub fn is_tunnel(name: &str, v4: &[std::net::Ipv4Addr]) -> bool {
    let name = name.to_ascii_lowercase();
    // macOS names Tailscale's interface like any other `utun`; its addresses give it away.
    let addressed = if name.starts_with("utun") { v4.iter().any(|a| !is_cgnat(*a)) } else { !v4.is_empty() };
    // `tunl` is Linux's IP-in-IP device (Calico and the like), not a VPN.
    addressed && !name.starts_with("tunl") && TUNNEL.iter().any(|t| name.starts_with(t) || name.contains(&format!(" {t}")) || (t.len() > 3 && name.contains(t)))
}

/// Tailscale's range (RFC 6598 shared address space).
fn is_cgnat(a: std::net::Ipv4Addr) -> bool { a.octets()[0] == 100 && (64..128).contains(&a.octets()[1]) }

/// The tunnels up now, with their addresses, sorted: a change means a new connection.
fn tunnels(nets: &mut sysinfo::Networks) -> Vec<String> {
    nets.refresh(true);
    let mut up: Vec<String> = nets.list().iter().filter_map(|(name, data)| {
        let v4: Vec<std::net::Ipv4Addr> = data.ip_networks().iter().filter_map(|n| match n.addr { std::net::IpAddr::V4(a) => Some(a), _ => None }).collect();
        is_tunnel(name, &v4).then(|| format!("{name} {}", v4.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(",")))
    }).collect();
    up.sort();
    up
}

/// The lookup used when the user's own is unset or fails.
const FALLBACK: &str = "https://ipinfo.io/json";

/// The exit seen from `custom` (the user's lookup URL; empty for none), else from ipinfo.io.
pub fn exit(custom: &str) -> Option<Exit> { first_exit(&[custom, FALLBACK]) }

/// The exit from the first of `urls` that answers, skipping empty ones.
fn first_exit(urls: &[&str]) -> Option<Exit> {
    urls.iter().map(|u| u.trim()).filter(|u| !u.is_empty()).find_map(exit_from)
}

/// The public IP and country from a JSON lookup at `url`: `ip`, and either `country` and
/// `country_code` (Ripple's own Worker, ipwho.is) or `country` as the code alone (ipinfo.io).
pub fn exit_from(url: &str) -> Option<Exit> {
    if !(url.starts_with("https://") || url.starts_with("http://")) { return None }
    let agent: ureq::Agent = crate::net::config().timeout_global(Some(Duration::from_secs(8))).build().into();
    let mut res = agent.get(url).call().ok()?;
    if res.status() != 200 { return None }
    let data = crate::net::read_json(&mut res);
    if data["success"].as_bool() == Some(false) { return None }
    let field = |k: &str| data[k].as_str().unwrap_or_default().trim().to_string();
    let (country, code) = match (field("country"), field("country_code").to_ascii_uppercase()) {
        (c, code) if code.is_empty() && c.len() == 2 => (String::new(), c.to_ascii_uppercase()),
        pair => pair,
    };
    let country = if country.is_empty() { country_name(&code).to_string() } else { country };
    let exit = Exit { ip: field("ip"), country, code };
    (!exit.ip.is_empty()).then_some(exit)
}

/// English names by ISO 3166-1 alpha-2 code (from CLDR), for lookups that give only the code.
const COUNTRIES: &str = "ACAscension Island|ADAndorra|AEUnited Arab Emirates|AFAfghanistan|AGAntigua & Barbuda|AIAnguilla|ALAlbania|AMArmenia|ANCuraçao|AOAngola|AQAntarctica|ARArgentina|ASAmerican Samoa|ATAustria|AUAustralia|AWAruba|AXÅland Islands|AZAzerbaijan|BABosnia & Herzegovina|BBBarbados|BDBangladesh|BEBelgium|BFBurkina Faso|BGBulgaria|BHBahrain|BIBurundi|BJBenin|BLSt. Barthélemy|BMBermuda|BNBrunei|BOBolivia|BQCaribbean Netherlands|BRBrazil|BSBahamas|BTBhutan|BUMyanmar (Burma)|BVBouvet Island|BWBotswana|BYBelarus|BZBelize|CACanada|CCCocos (Keeling) Islands|CDCongo - Kinshasa|CFCentral African Republic|CGCongo - Brazzaville|CHSwitzerland|CICôte d’Ivoire|CKCook Islands|CLChile|CMCameroon|CNChina|COColombia|CPClipperton Island|CQSark|CRCosta Rica|CSSerbia|CUCuba|CVCape Verde|CWCuraçao|CXChristmas Island|CYCyprus|CZCzechia|DDGermany|DEGermany|DGDiego Garcia|DJDjibouti|DKDenmark|DMDominica|DODominican Republic|DYBenin|DZAlgeria|EACeuta & Melilla|ECEcuador|EEEstonia|EGEgypt|EHWestern Sahara|EREritrea|ESSpain|ETEthiopia|FIFinland|FJFiji|FKFalkland Islands|FMMicronesia|FOFaroe Islands|FRFrance|FXFrance|GAGabon|GBUnited Kingdom|GDGrenada|GEGeorgia|GFFrench Guiana|GGGuernsey|GHGhana|GIGibraltar|GLGreenland|GMGambia|GNGuinea|GPGuadeloupe|GQEquatorial Guinea|GRGreece|GSSouth Georgia & South Sandwich Islands|GTGuatemala|GUGuam|GWGuinea-Bissau|GYGuyana|HKHong Kong SAR China|HMHeard & McDonald Islands|HNHonduras|HRCroatia|HTHaiti|HUHungary|HVBurkina Faso|ICCanary Islands|IDIndonesia|IEIreland|ILIsrael|IMIsle of Man|INIndia|IOBritish Indian Ocean Territory|IQIraq|IRIran|ISIceland|ITItaly|JEJersey|JMJamaica|JOJordan|JPJapan|KEKenya|KGKyrgyzstan|KHCambodia|KIKiribati|KMComoros|KNSt. Kitts & Nevis|KPNorth Korea|KRSouth Korea|KWKuwait|KYCayman Islands|KZKazakhstan|LALaos|LBLebanon|LCSt. Lucia|LILiechtenstein|LKSri Lanka|LRLiberia|LSLesotho|LTLithuania|LULuxembourg|LVLatvia|LYLibya|MAMorocco|MCMonaco|MDMoldova|MEMontenegro|MFSt. Martin|MGMadagascar|MHMarshall Islands|MKNorth Macedonia|MLMali|MMMyanmar (Burma)|MNMongolia|MOMacao SAR China|MPNorthern Mariana Islands|MQMartinique|MRMauritania|MSMontserrat|MTMalta|MUMauritius|MVMaldives|MWMalawi|MXMexico|MYMalaysia|MZMozambique|NANamibia|NCNew Caledonia|NENiger|NFNorfolk Island|NGNigeria|NHVanuatu|NINicaragua|NLNetherlands|NONorway|NPNepal|NRNauru|NUNiue|NZNew Zealand|OMOman|PAPanama|PEPeru|PFFrench Polynesia|PGPapua New Guinea|PHPhilippines|PKPakistan|PLPoland|PMSt. Pierre & Miquelon|PNPitcairn Islands|PRPuerto Rico|PSPalestinian Territories|PTPortugal|PWPalau|PYParaguay|QAQatar|RERéunion|RHZimbabwe|RORomania|RSSerbia|RURussia|RWRwanda|SASaudi Arabia|SBSolomon Islands|SCSeychelles|SDSudan|SESweden|SGSingapore|SHSt. Helena|SISlovenia|SJSvalbard & Jan Mayen|SKSlovakia|SLSierra Leone|SMSan Marino|SNSenegal|SOSomalia|SRSuriname|SSSouth Sudan|STSão Tomé & Príncipe|SURussia|SVEl Salvador|SXSint Maarten|SYSyria|SZEswatini|TATristan da Cunha|TCTurks & Caicos Islands|TDChad|TFFrench Southern Territories|TGTogo|THThailand|TJTajikistan|TKTokelau|TLTimor-Leste|TMTurkmenistan|TNTunisia|TOTonga|TPTimor-Leste|TRTürkiye|TTTrinidad & Tobago|TVTuvalu|TWTaiwan|TZTanzania|UAUkraine|UGUganda|UKUnited Kingdom|UMU.S. Outlying Islands|USUnited States|UYUruguay|UZUzbekistan|VAVatican City|VCSt. Vincent & Grenadines|VDVietnam|VEVenezuela|VGBritish Virgin Islands|VIU.S. Virgin Islands|VNVietnam|VUVanuatu|WFWallis & Futuna|WSSamoa|YDYemen|YEYemen|YTMayotte|YUSerbia|ZASouth Africa|ZMZambia|ZRCongo - Kinshasa|ZWZimbabwe";

/// The English name for `code`; empty when it is no country.
fn country_name(code: &str) -> &'static str {
    if code.len() != 2 { return "" }
    COUNTRIES.split('|').find_map(|e| e.strip_prefix(code)).unwrap_or_default()
}

/// How long to wait after `failures` failed lookups in a row: each retry may reach ipinfo.io, so
/// a lookup that keeps failing (the user's own service down, say) asks it rarely.
fn retry_after(failures: u32) -> Duration {
    Duration::from_secs(match failures { 0 | 1 => 60, 2 => 300, _ => 900 })
}

/// A lookup made before a new tunnel's routes are up goes out the usual interface and reads
/// the home exit; one this long after catches that.
const CONFIRM: Duration = Duration::from_secs(30);

/// Calls `on` with the tunnel's exit when one comes up or changes, and None when it goes down.
/// An exit the lookup can't find still reports, empty, and is looked up again after `retry_after`.
/// A new tunnel's first exit is looked up once more after `CONFIRM`, in case its routes came late.
/// `lookup` gives the user's lookup URL (empty for none), or None while VPN alerts are off: then
/// nothing is looked up. Runs for good: call it on a thread of its own.
pub fn watch(lookup: impl Fn() -> Option<String>, on: impl Fn(Option<Exit>)) {
    let mut nets = sysinfo::Networks::new();
    let mut last: Vec<String> = Vec::new();
    // Lookups for this tunnel that failed in a row, and when to try again.
    let (mut failures, mut retry_at) = (0, None::<Instant>);
    // The lookup URL last used: a new one in Settings looks the exit up again.
    let mut used: Option<String> = None;
    loop {
        // Off, it forgets the tunnel, so turning it on reports the one up then.
        let url = lookup();
        let now = if url.is_some() { tunnels(&mut nets) } else { Vec::new() };
        if now.is_empty() {
            if !last.is_empty() { on(None) }
        } else if now != last || url != used || retry_at.is_some_and(|at| Instant::now() >= at) {
            // The tunnel's routes may land a moment after its address does.
            let new = now != last;
            if new { std::thread::sleep(Duration::from_secs(1)); failures = 0 }
            let found = exit(url.as_deref().unwrap_or_default());
            used = url.clone();
            (failures, retry_at) = match found {
                Some(_) => (0, new.then(|| Instant::now() + CONFIRM)),
                None => (failures + 1, Some(Instant::now() + retry_after(failures + 1))),
            };
            // A re-lookup that fails keeps the exit already shown; a new tunnel reports even with none.
            if new || found.is_some() { on(Some(found.unwrap_or_default())) }
        }
        last = now;
        std::thread::sleep(Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnels_are_named_like_one_and_hold_an_ipv4_address() {
        let ip = |s: &str| s.parse::<std::net::Ipv4Addr>().unwrap();
        for name in ["wg0", "tun0", "ppp0", "nordlynx", "proton0", "utun4", "WireGuard Tunnel", "Mullvad", "OpenVPN Wintun", "ProtonVPN TUN"] {
            assert!(is_tunnel(name, &[ip("10.2.0.2")]), "{name}");
        }
        for name in ["eth0", "wlan0", "en0", "Ethernet", "Wi-Fi", "lo", "docker0", "virbr0", "bluetooth-pan", "Intel(R) Wi-Fi 6 AX201", "tailscale0", "ztabc123", "tunl0"] {
            assert!(!is_tunnel(name, &[ip("10.2.0.2")]), "{name}");
        }
        assert!(!is_tunnel("wg0", &[]), "no IPv4 address, no tunnel");
        // 100.64/10 rules out only a macOS utun (Tailscale there); a named VPN on such an address counts.
        assert!(!is_tunnel("utun3", &[ip("100.101.2.3")]));
        assert!(is_tunnel("utun3", &[ip("100.101.2.3"), ip("10.8.0.2")]));
        assert!(is_tunnel("wg0", &[ip("100.64.0.5")]) && is_tunnel("WireGuard Tunnel", &[ip("100.64.0.5")]));
        assert!(is_cgnat("100.101.2.3".parse().unwrap()) && !is_cgnat("100.128.0.1".parse().unwrap()) && !is_cgnat("10.2.0.2".parse().unwrap()));
    }

    #[test]
    fn the_exit_reads_the_ip_and_country_from_either_shape() {
        use crate::testserver::{Response, json, serve};
        use serde_json::json;
        let sweden = Exit { ip: "185.65.135.1".into(), country: "Sweden".into(), code: "SE".into() };
        let base = serve(|r| match r.path.as_str() {
            "/worker" => json(200, json!({ "ip": "185.65.135.1", "success": true, "country": "Sweden", "country_code": "se" })),
            "/ipinfo" => json(200, json!({ "ip": "185.65.135.1", "city": "Stockholm", "country": "SE" })),
            "/failed" => json(200, json!({ "success": false, "ip": "" })),
            _ => Response { status: 500, headers: vec![], body: String::new() },
        });
        assert_eq!(exit_from(&format!("{base}/worker")).as_ref(), Some(&sweden));
        assert_eq!(exit_from(&format!("{base}/ipinfo")).as_ref(), Some(&sweden), "a code alone gets its name");
        assert_eq!(exit_from(&format!("{base}/failed")), None);
        assert_eq!(exit_from(&format!("{base}/down")), None);
        assert_eq!(exit_from("file:///etc/hosts"), None);
        // The user's lookup first; a failing or empty one gives way to the next.
        assert_eq!(first_exit(&[&format!("{base}/down"), &format!("{base}/ipinfo")]).as_ref(), Some(&sweden));
        assert_eq!(first_exit(&[" ", &format!("{base}/worker")]).as_ref(), Some(&sweden));
        assert_eq!(first_exit(&["", &format!("{base}/failed")]), None);
        assert_eq!([1, 2, 3, 9].map(|n| retry_after(n).as_secs()), [60, 300, 900, 900], "failed lookups back off");
        assert_eq!(sweden.label(), "SE 185.65.135.1");
        assert_eq!(Exit::default().label(), "VPN", "a failed lookup still names the tunnel");
        assert_eq!((country_name("NZ"), country_name("US"), country_name("ZZ"), country_name("")), ("New Zealand", "United States", "", ""));
    }
}
