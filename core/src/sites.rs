//! Websites where completion stays off for privacy: banks, cards, brokers and crypto exchanges in
//! Japan and the United States, password managers on the web, account and sign-in pages, and
//! government sites. A site matches its domain and every subdomain of it. The list is fixed, with
//! no setting, and covers the main sites rather than every one.

/// Domains of sensitive sites, lower case, matched with their subdomains.
const SENSITIVE_SITES: &[&str] = &[
    // Japanese banks.
    "bk.mufg.jp",
    "smbc.co.jp",
    "mizuhobank.co.jp",
    "jp-bank.japanpost.jp",
    "resonabank.co.jp",
    "netbk.co.jp",
    "rakuten-bank.co.jp",
    "paypay-bank.co.jp",
    "sonybank.net",
    "aeonbank.co.jp",
    "jibunbank.co.jp",
    "sbishinseibank.co.jp",
    "gmo-aozora.com",
    "sevenbank.co.jp",
    "smbctb.co.jp",
    // Japanese cards.
    "rakuten-card.co.jp",
    "smbc-card.com",
    "cr.mufg.jp",
    "jcb.co.jp",
    "saisoncard.co.jp",
    "eposcard.co.jp",
    // Japanese brokers and crypto exchanges.
    "sbisec.co.jp",
    "rakuten-sec.co.jp",
    "monex.co.jp",
    "matsui.co.jp",
    "kabu.com",
    "nomura.co.jp",
    "daiwa.jp",
    "smbcnikko.co.jp",
    "sc.mufg.jp",
    "bitflyer.com",
    "coincheck.com",
    "bitbank.cc",
    // US banks and cards.
    "chase.com",
    "bankofamerica.com",
    "wellsfargo.com",
    "citi.com",
    "citibank.com",
    "capitalone.com",
    "usbank.com",
    "pnc.com",
    "truist.com",
    "ally.com",
    "discover.com",
    "americanexpress.com",
    // US brokers, crypto exchanges and payments.
    "schwab.com",
    "fidelity.com",
    "vanguard.com",
    "robinhood.com",
    "etrade.com",
    "merrilledge.com",
    "interactivebrokers.com",
    "coinbase.com",
    "kraken.com",
    "gemini.com",
    "paypal.com",
    "venmo.com",
    // Password managers on the web.
    "1password.com",
    "bitwarden.com",
    "pass.proton.me",
    "lastpass.com",
    "dashlane.com",
    "keepersecurity.com",
    "passwords.google.com",
    // Account and sign-in pages.
    "accounts.google.com",
    "myaccount.google.com",
    "login.microsoftonline.com",
    "login.live.com",
    "account.live.com",
    "account.microsoft.com",
    "account.apple.com",
    "appleid.apple.com",
    "idmsa.apple.com",
    "login.yahoo.co.jp",
    "accounts.yahoo.co.jp",
    "login.yahoo.com",
    // Government and tax.
    "myna.go.jp",
    "e-tax.nta.go.jp",
    "nenkin.go.jp",
    "irs.gov",
    "ssa.gov",
    "login.gov",
    "id.me",
];

/// The host of an address as a browser shows it, with or without a scheme: `bk.mufg.jp/x`,
/// `https://user@www.chase.com:443/x?y`. Lower case, without a trailing dot; None when there is
/// none, as for a search typed into the address bar.
pub fn host_of(address: &str) -> Option<String> {
    let rest = address.trim();
    let rest = match rest.find("://") {
        Some(index) => &rest[index + 3..],
        None => rest,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty() && host.contains('.') && !host.contains(char::is_whitespace)).then_some(host)
}

/// Whether an address (a URL, or what a browser's address bar shows) is on a sensitive site.
pub fn is_sensitive_site(address: &str) -> bool {
    let Some(host) = host_of(address) else {
        return false;
    };
    SENSITIVE_SITES.iter().any(|site| {
        host == *site
            || host
                .strip_suffix(site)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_read_with_or_without_a_scheme() {
        assert_eq!(host_of("bk.mufg.jp/x").as_deref(), Some("bk.mufg.jp"));
        assert_eq!(
            host_of("https://user@WWW.Chase.com.:443/a?b#c").as_deref(),
            Some("www.chase.com")
        );
        assert_eq!(host_of("weather tomorrow"), None);
        assert_eq!(host_of(""), None);
        assert_eq!(host_of("about:blank"), None);
    }

    #[test]
    fn sites_match_their_subdomains_only() {
        assert!(is_sensitive_site("https://direct.bk.mufg.jp/"));
        assert!(is_sensitive_site("www.sbisec.co.jp/ETGate"));
        assert!(is_sensitive_site("https://accounts.google.com/signin"));
        assert!(is_sensitive_site("https://www.irs.gov/"));
        assert!(is_sensitive_site("https://vault.bitwarden.com/#/vault"));
        assert!(!is_sensitive_site("https://notchase.com/"));
        assert!(!is_sensitive_site("https://chase.com.example.org/"));
        assert!(!is_sensitive_site("https://mail.proton.me/"));
        assert!(!is_sensitive_site(
            "https://www.google.com/search?q=chase.com"
        ));
        assert!(!is_sensitive_site("https://www.nta.go.jp/"));
    }

    #[test]
    fn the_list_is_lower_case_without_duplicates() {
        let mut seen = std::collections::HashSet::new();
        for site in SENSITIVE_SITES {
            assert_eq!(*site, site.to_ascii_lowercase());
            assert!(seen.insert(site), "{site}");
        }
    }
}
