//! uBlock Origin's scriptlets (`+js(...)` filters) for adblock-rust.
//!
//! uBlock keeps them as ES modules in `src/js/resources/`: plain top-level
//! functions, registered either with `registerScriptlet(fn, { name, ... })` or
//! with `builtinScriptlets.push({ name, fn, ... })`. adblock-rust understands
//! "function" resources (`fn/javascript`): the source of one function plus the
//! names of the functions it needs. This module turns the files into those.
//! Brave does the same with Node at build time; we have no Node, so the files
//! are read as text. The layout is regular enough: every top-level function
//! starts at column 0 and ends with a `}` alone at column 0.

use adblock::resources::{MimeType, PermissionMask, Resource, ResourceType};
use regex::Regex;
use std::collections::HashMap;

/// Raw files, from the uBlock repository's default branch.
pub const BASE_URL: &str = "https://raw.githubusercontent.com/gorhill/uBlock/master/src/js/resources/";
/// Used to list the folder; the fallback below covers it when GitHub's API refuses.
pub const LIST_URL: &str = "https://api.github.com/repos/gorhill/uBlock/contents/src/js/resources";
pub const FALLBACK_FILES: &[&str] = &[
    "abort-current-script.js", "attribute.js", "base.js", "cookie.js", "create-html.js",
    "href-sanitizer.js", "json-edit.js", "json-prune.js", "localstorage.js", "noeval.js",
    "object-prune.js", "parse-replace.js", "prevent-addeventlistener.js", "prevent-bab.js",
    "prevent-clipboard-write.js", "prevent-dialog.js", "prevent-fetch.js", "prevent-innerHTML.js",
    "prevent-navigation.js", "prevent-settimeout.js", "prevent-xhr.js", "proxy-apply.js",
    "replace-argument.js", "run-at.js", "safe-self.js", "scriptlets.js", "set-constant.js",
    "shared.js", "spoof-css.js", "stack-trace.js", "utils.js", "vod.js",
];

/// Lists filters from uBlock's own lists may use "trusted" scriptlets.
pub const TRUSTED: PermissionMask = PermissionMask::from_bits(1);

/// File names from the GitHub API's JSON listing of the folder.
pub fn file_names(listing: &str) -> Vec<String> {
    let re = Regex::new(r#""name"\s*:\s*"([A-Za-z0-9_.-]+\.js)""#).unwrap();
    re.captures_iter(listing).map(|c| c[1].to_string()).collect()
}

enum Dep {
    Name(String),
    Ident(String),
}

struct Registration {
    ident: String,
    name: String,
    aliases: Vec<String>,
    deps: Vec<Dep>,
    trusted: bool,
}

/// Top-level functions: identifier -> source starting with `function name(`.
fn functions(text: &str, out: &mut HashMap<String, String>) {
    let start = Regex::new(r"^(?:export\s+)?function\s+([A-Za-z_$][\w$]*)\s*\(").unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if let Some(c) = start.captures(lines[i]) {
            let name = c[1].to_string();
            let mut body = vec![lines[i].trim_start_matches("export ").trim_start()];
            let mut j = i + 1;
            while j < lines.len() {
                body.push(lines[j]);
                if lines[j].trim_end() == "}" {
                    break;
                }
                j += 1;
            }
            out.insert(name, body.join("\n"));
            i = j;
        }
        i += 1;
    }
}

/// `registerScriptlet(...)` and `builtinScriptlets.push({...})` blocks.
fn registrations(text: &str, out: &mut Vec<Registration>) {
    let lines: Vec<&str> = text.lines().collect();
    let name_re = Regex::new(r#"name:\s*'([^']+)'"#).unwrap();
    let fn_re = Regex::new(r"\bfn:\s*([A-Za-z_$][\w$]*)").unwrap();
    let list_re = |key: &str| Regex::new(&format!(r"{key}:\s*\[([^\]]*)\]")).unwrap();
    let (aliases_re, deps_re) = (list_re("aliases"), list_re("dependencies"));
    let quoted = Regex::new(r#"'([^']+)'"#).unwrap();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let opened = line.starts_with("registerScriptlet(") || line.starts_with("builtinScriptlets.push(");
        if !opened {
            i += 1;
            continue;
        }
        let mut block = String::new();
        let mut j = i;
        while j < lines.len() {
            block.push_str(lines[j]);
            block.push('\n');
            if lines[j].starts_with("});") {
                break;
            }
            j += 1;
        }
        i = j + 1;
        let ident = if let Some(rest) = line.strip_prefix("registerScriptlet(") {
            rest.split(',').next().unwrap_or_default().trim().to_string()
        } else {
            fn_re.captures(&block).map(|c| c[1].to_string()).unwrap_or_default()
        };
        let Some(name) = name_re.captures(&block).map(|c| c[1].to_string()) else { continue };
        if ident.is_empty() {
            continue;
        }
        let aliases = aliases_re
            .captures(&block)
            .map(|c| quoted.captures_iter(&c[1]).map(|q| q[1].to_string()).collect())
            .unwrap_or_default();
        let deps = deps_re
            .captures(&block)
            .map(|c| {
                c[1].split(',')
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(|d| match d.strip_prefix('\'').and_then(|d| d.strip_suffix('\'')) {
                        Some(name) => Dep::Name(name.to_string()),
                        None => Dep::Ident(d.to_string()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let trusted = block.contains("requiresTrust: true");
        out.push(Registration { ident, name, aliases, deps, trusted });
    }
}

/// adblock-rust resources from uBlock's resource files (name, contents).
pub fn assemble(files: &[(String, String)]) -> Vec<Resource> {
    let mut sources = HashMap::new();
    let mut regs = Vec::new();
    for (_, text) in files {
        functions(text, &mut sources);
        registrations(text, &mut regs);
    }
    let name_of: HashMap<&str, &str> = regs.iter().map(|r| (r.ident.as_str(), r.name.as_str())).collect();
    regs.iter()
        .filter_map(|r| {
            let source = sources.get(&r.ident)?;
            let dependencies = r
                .deps
                .iter()
                .filter_map(|d| match d {
                    Dep::Name(n) => Some(n.clone()),
                    Dep::Ident(i) => name_of.get(i.as_str()).map(|n| n.to_string()),
                })
                .collect();
            Some(Resource {
                name: r.name.clone(),
                aliases: r.aliases.clone(),
                // Scriptlets that filters call (`json-prune.js`) are injectable
                // JavaScript; helpers (`safe-self.fn`) only ever come in as dependencies.
                kind: ResourceType::Mime(if r.name.ends_with(".js") {
                    MimeType::ApplicationJavascript
                } else {
                    MimeType::FnJavascript
                }),
                content: crate::extensions::base64(source.as_bytes()),
                dependencies,
                permission: if r.trusted { TRUSTED } else { PermissionMask::default() },
            })
        })
        .collect()
}

/// The scriptlets of a page, ready to run: uBlock's scriptlets read a shared
/// `scriptletGlobals` object, which their own injector normally provides.
pub fn wrap(injected: &str) -> String {
    format!("(function(){{const scriptletGlobals={{}};\n{injected}\n}})();")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"import { registerScriptlet } from './base.js';
export function safeSelf() {
    if ( scriptletGlobals.safeSelf ) { return scriptletGlobals.safeSelf; }
    return {};
}
registerScriptlet(safeSelf, {
    name: 'safe-self.fn',
});
function jsonPrune(a = '') {
    const safe = safeSelf();
    if ( a ) {
        return;
    }
}
registerScriptlet(jsonPrune, {
    name: 'json-prune.js',
    aliases: [ 'jp.js' ],
    dependencies: [
        safeSelf,
        'run-at.fn',
    ],
});
builtinScriptlets.push({
    name: 'run-at.fn',
    fn: runAt,
    requiresTrust: true,
});
function runAt(fn) {
    fn();
}
"#;

    #[test]
    fn assembles_function_resources() {
        let res = assemble(&[("x.js".into(), SAMPLE.into())]);
        let jp = res.iter().find(|r| r.name == "json-prune.js").expect("json-prune");
        assert_eq!(jp.aliases, vec!["jp.js"]);
        assert_eq!(jp.dependencies, vec!["safe-self.fn", "run-at.fn"]);
        let run_at = res.iter().find(|r| r.name == "run-at.fn").unwrap();
        assert_eq!(run_at.permission.to_bits(), 1);

        // The engine can now run a filter that uses them.
        let mut set = adblock::FilterSet::new(false);
        set.add_filter_list(
            "example.com##+js(json-prune, ads)".to_string(),
            adblock::lists::ParseOptions { permissions: TRUSTED, ..Default::default() },
        );
        let mut engine = adblock::Engine::new_with_filter_set(set);
        engine.use_resources(res);
        let script = engine.url_cosmetic_resources("https://example.com/").injected_script;
        assert!(script.contains("jsonPrune(\"ads\")"), "{script}");
        assert!(script.contains("function safeSelf()") && script.contains("function runAt("));
    }

    /// Against the real uBlock files: `UBO_TEST_DIR` holds `ubo/*.js` and the lists.
    #[test]
    fn real_youtube_scriptlets() {
        let Ok(dir) = std::env::var("UBO_TEST_DIR") else { return };
        let dir = std::path::Path::new(&dir);
        let files: Vec<_> = std::fs::read_dir(dir.join("ubo"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| (p.file_name().unwrap().to_string_lossy().to_string(), std::fs::read_to_string(&p).unwrap()))
            .collect();
        let res = assemble(&files);
        eprintln!("resources: {}", res.len());
        let mut set = adblock::FilterSet::new(false);
        for l in ["filters", "quick-fixes", "unbreak", "privacy"] {
            let text = std::fs::read_to_string(dir.join(format!("{l}.txt"))).unwrap();
            set.add_filter_list(text, adblock::lists::ParseOptions { permissions: TRUSTED, ..Default::default() });
        }
        let mut engine = adblock::Engine::new_with_filter_set(set);
        engine.use_resources(res);
        let script = engine.url_cosmetic_resources("https://www.youtube.com/watch?v=x").injected_script;
        std::fs::write(dir.join("yt-injected.js"), wrap(&script)).unwrap();
        assert!(script.contains("adPlacements"), "no YouTube scriptlets");
    }
}
