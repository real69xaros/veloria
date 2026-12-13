//! Tracking parameters: the ids that ad networks and newsletters glue to links
//! (utm_*, fbclid, gclid...) so the next site knows where you came from. They
//! are removed before a page loads.

/// Parameters removed on every site.
const ANYWHERE: &[&str] = &[
    // Google, Microsoft, Meta and other ad networks
    "gclid", "gclsrc", "dclid", "gbraid", "wbraid", "gad_source", "gad_campaignid", "msclkid", "fbclid",
    "yclid", "ttclid", "twclid", "li_fat_id", "epik", "rdt_cid", "srsltid",
    // Newsletters and marketing tools
    "mc_cid", "mc_eid", "_hsenc", "_hsmi", "__hssc", "__hstc", "__hsfp", "hsctatracking", "mkt_tok",
    "oly_anon_id", "oly_enc_id", "vero_id", "vero_conv", "rb_clickid", "s_cid", "_openstat", "wickedid",
    "igshid", "igsh", "ref_src", "ref_url", "trk", "trkcampaign", "sc_campaign", "sc_channel", "sc_content",
    "sc_medium", "sc_outcome", "sc_geo", "sc_country",
];

/// Parameters removed only on the sites that use them for tracking
/// (elsewhere the same name can mean something real).
const ON_SITE: &[(&str, &[&str])] = &[
    ("youtube.com", &["si", "pp", "feature"]),
    ("youtu.be", &["si", "feature"]),
    ("open.spotify.com", &["si", "context"]),
    ("instagram.com", &["igsh", "img_index"]),
    ("x.com", &["s", "t"]),
    ("twitter.com", &["s", "t"]),
    ("tiktok.com", &["_r", "_t", "is_from_webapp", "sender_device", "sender_web_id"]),
    ("amazon.com", &["ref", "ref_", "pf_rd_r", "pf_rd_p", "pd_rd_r", "pd_rd_w", "pd_rd_wg", "content-id", "psc"]),
    ("linkedin.com", &["trackingid", "lipi", "refid", "trk"]),
    ("reddit.com", &["share_id", "utm_name", "rdt"]),
];

fn tracked_anywhere(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.starts_with("utm_") || ANYWHERE.contains(&key.as_str())
}

fn tracked_on(host: &str, key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ON_SITE.iter().any(|(site, keys)| {
        (host == *site || host.ends_with(&format!(".{site}"))) && keys.contains(&key.as_str())
    })
}

/// The address without its tracking parameters, or None when there is nothing to remove.
/// Everything else (order, encoding, the #fragment) is kept as it was.
pub fn clean_url(url: &str) -> Option<String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let (before_hash, hash) = match url.find('#') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    };
    let (base, query) = before_hash.split_once('?')?;
    let host = url::Url::parse(url).ok()?.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    let kept: Vec<&str> = query
        .split('&')
        .filter(|part| {
            let key = part.split('=').next().unwrap_or_default();
            let key = url::form_urlencoded::parse(key.as_bytes()).next().map(|(k, _)| k.into_owned()).unwrap_or_default();
            !part.is_empty() && !tracked_anywhere(&key) && !tracked_on(&host, &key)
        })
        .collect();
    if kept.len() == query.split('&').filter(|p| !p.is_empty()).count() {
        return None;
    }
    Some(if kept.is_empty() { format!("{base}{hash}") } else { format!("{base}?{}{hash}", kept.join("&")) })
}

#[cfg(test)]
mod tests {
    use super::clean_url;

    #[test]
    fn removes_trackers_keeps_the_rest() {
        assert_eq!(
            clean_url("https://example.com/a?utm_source=x&id=5&fbclid=abc#top").as_deref(),
            Some("https://example.com/a?id=5#top")
        );
        assert_eq!(clean_url("https://example.com/?gclid=1&UTM_Medium=2").as_deref(), Some("https://example.com/"));
        assert_eq!(clean_url("https://example.com/?q=a%20b&page=2"), None);
        assert_eq!(clean_url("https://example.com/"), None);
        assert_eq!(clean_url("chrome-extension://abc/x.html?utm_source=1"), None);
    }

    #[test]
    fn site_rules_only_on_their_site() {
        assert_eq!(
            clean_url("https://www.youtube.com/watch?v=abc&si=XYZ&t=30").as_deref(),
            Some("https://www.youtube.com/watch?v=abc&t=30")
        );
        assert_eq!(clean_url("https://youtu.be/abc?si=XYZ").as_deref(), Some("https://youtu.be/abc"));
        // "si" and "t" mean something else on other sites.
        assert_eq!(clean_url("https://example.com/?si=1&t=2"), None);
        assert_eq!(clean_url("https://x.com/user/status/1?s=20&t=abc").as_deref(), Some("https://x.com/user/status/1"));
    }
}
