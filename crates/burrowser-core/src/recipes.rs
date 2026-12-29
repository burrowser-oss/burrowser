//! Site recipes: small scripts that read one kind of page and return JSON, so an agent does not
//! have to work a site click by click ("reddit/hot", "github/repo").
//!
//! They ship inside the app (`recipes/`): `index.json` describes them, one file per recipe holds
//! its `run(ctx, args)`. Nothing is downloaded, so what runs in a signed-in profile is what was
//! reviewed. A recipe only reads: it runs in the page's isolated world, gets its data from the
//! document or through `ctx`, which makes GET requests to the recipe's own hosts and nothing else.
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{CoreError, Result};

/// How long a recipe may take in the page. Below the CDP command timeout (30 s), so a slow one
/// ends with its own message.
const RUN_MS: u64 = 25_000;
/// How long a recipe waits for content that the page renders late (`ctx.waitMs`).
const WAIT_MS: u64 = 15_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArgType {
    String,
    Number,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeArg {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ArgType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipe {
    /// `<site>/<command>`.
    pub id: String,
    pub summary: String,
    /// The hosts it may run on and read from, exactly.
    pub domains: Vec<String>,
    /// The page it opens first; `{name}` stands for an argument.
    pub entry: String,
    pub needs_sign_in: bool,
    pub args: Vec<RecipeArg>,
}

macro_rules! sources {
    ($($id:literal),* $(,)?) => {
        &[$(($id, include_str!(concat!("../recipes/", $id, ".js")))),*]
    };
}

const SOURCES: &[(&str, &str)] = sources![
    "amazon/search",
    "duckduckgo/search",
    "github/repo",
    "google/search",
    "hackernews/item",
    "hackernews/top",
    "indeed/jobs",
    "ipify/exit-ip",
    "medium/tag",
    "npm/package",
    "pypi/package",
    "reddit/comments",
    "reddit/hot",
    "reddit/search",
    "walmart/search",
    "x/timeline",
    "yelp/search",
];

static ALL: LazyLock<Vec<Recipe>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../recipes/index.json")).expect("recipes/index.json is valid"));

pub fn all() -> &'static [Recipe] {
    &ALL
}

/// All recipes, or those of one site ("reddit" or "www.reddit.com").
pub fn list(site: Option<&str>) -> Vec<&'static Recipe> {
    let site = site.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    all().iter().filter(|r| site.as_deref().is_none_or(|s| r.site() == s || r.allows_host(s))).collect()
}

pub fn find(id: &str) -> Result<&'static Recipe> {
    if let Some(r) = all().iter().find(|r| r.id == id) {
        return Ok(r);
    }
    let site = id.split('/').next().unwrap_or_default();
    let near: Vec<&str> = all().iter().filter(|r| r.site() == site).map(|r| r.id.as_str()).collect();
    Err(CoreError::InvalidInput(if near.is_empty() {
        format!("There is no recipe \"{id}\". Call list_recipes to see them all.")
    } else {
        format!("There is no recipe \"{id}\". This site has: {}.", near.join(", "))
    }))
}

/// The page-side half. `ctx` is all a recipe gets besides the document.
const CTX: &str = r#"{
  profileName: input.profileName,
  waitMs: input.waitMs,
  sleep: (ms) => new Promise((done) => setTimeout(done, Math.min(Math.max(Number(ms) || 0, 0), 5000))),
  async fetchText(path) {
    const target = new URL(String(path), location.href);
    if (target.protocol !== 'https:' || !input.domains.includes(target.hostname)) throw new Error('this recipe may not read ' + target.host);
    const res = await fetch(target.href, { credentials: 'include' });
    if (!res.ok) throw new Error('HTTP ' + res.status + ' from ' + target.host + target.pathname);
    return res.text();
  },
  async fetchJson(path) {
    const text = await this.fetchText(path);
    try { return JSON.parse(text); } catch { throw new Error('the site did not answer with JSON: ' + text.slice(0, 200)); }
  },
}"#;

impl Recipe {
    fn site(&self) -> &str {
        self.id.split('/').next().unwrap_or_default()
    }

    fn source(&self) -> &'static str {
        SOURCES.iter().find(|(id, _)| *id == self.id).map(|(_, s)| *s).expect("every recipe in index.json has a source")
    }

    pub fn allows_host(&self, host: &str) -> bool {
        self.domains.iter().any(|d| d == host)
    }

    /// What `list_recipes` shows.
    pub fn describe(&self) -> Value {
        let mut v = json!({ "id": self.id, "summary": self.summary, "args": self.args });
        if self.needs_sign_in {
            v["needsSignIn"] = json!(true);
        }
        v
    }

    /// Checks the caller's arguments and fills in defaults. An unknown name is an error: it is
    /// usually a typo, and leaving it out would answer a different question.
    pub fn arguments(&self, given: &Map<String, Value>) -> Result<Map<String, Value>> {
        let bad = |m: String| CoreError::InvalidInput(format!("{}: {m}", self.id));
        if let Some(name) = given.keys().find(|k| !self.args.iter().any(|a| a.name == **k)) {
            let known: Vec<&str> = self.args.iter().map(|a| a.name.as_str()).collect();
            return Err(bad(format!("there is no argument \"{name}\". It takes: {}.", if known.is_empty() { "none".into() } else { known.join(", ") })));
        }
        let mut out = Map::new();
        for a in &self.args {
            let value = given.get(&a.name).filter(|v| !v.is_null() && v.as_str() != Some(""));
            match value {
                Some(v) => {
                    out.insert(a.name.clone(), a.check(v).map_err(bad)?);
                }
                None if a.required => return Err(bad(format!("the argument \"{}\" is required", a.name))),
                None => {
                    if let Some(d) = &a.default {
                        out.insert(a.name.clone(), d.clone());
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn entry_url(&self, args: &Map<String, Value>) -> String {
        let mut url = self.entry.clone();
        for a in &self.args {
            let value = match args.get(&a.name) {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => String::new(),
            };
            url = url.replace(&format!("{{{}}}", a.name), &encode(&value));
        }
        url
    }

    /// The expression to evaluate in the page's isolated world.
    pub fn script(&self, args: &Map<String, Value>, profile: &str) -> String {
        let input = json!({ "args": args, "domains": self.domains, "profileName": profile, "waitMs": WAIT_MS })
            .to_string()
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        format!(
            "(async () => {{\nconst input = {input};\nconst ctx = {CTX};\nconst run = (() => {{\n{}\nreturn run;\n}})();\n\
             return await Promise.race([run(ctx, input.args), new Promise((_, fail) => setTimeout(() => fail(new Error('the page took too long')), {RUN_MS}))]);\n}})()",
            self.source()
        )
    }
}

impl RecipeArg {
    fn check(&self, v: &Value) -> std::result::Result<Value, String> {
        let name = &self.name;
        match self.kind {
            ArgType::String => match v {
                Value::String(_) => Ok(v.clone()),
                Value::Number(n) => Ok(json!(n.to_string())),
                _ => Err(format!("the argument \"{name}\" must be text")),
            },
            ArgType::Number => {
                let n = v.as_u64().or_else(|| v.as_str()?.trim().parse().ok());
                let n = n.ok_or_else(|| format!("the argument \"{name}\" must be a whole number, 0 or more"))?;
                match self.max {
                    Some(max) if n > max => Err(format!("the argument \"{name}\" can be at most {max}")),
                    _ => Ok(json!(n)),
                }
            }
        }
    }
}

/// Percent-encodes everything but unreserved characters, like `encodeURIComponent`.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn every_recipe_is_complete_and_only_reads_its_own_site() {
        let all = all();
        assert!(all.len() >= 10);
        for r in all {
            let (site, command) = r.id.split_once('/').expect("site/command");
            assert!(!site.is_empty() && !command.is_empty());
            assert!(r.source().contains("async function run(ctx"), "{}", r.id);
            let entry = url::Url::parse(&r.entry.replace(['{', '}'], "x")).unwrap();
            assert_eq!(entry.scheme(), "https", "{}", r.id);
            assert!(r.allows_host(entry.host_str().unwrap()), "{}", r.id);
            // every {name} in the entry is a declared argument, and none is in the host
            assert!(!r.entry.split('/').nth(2).unwrap().contains('{'), "{}", r.id);
            for part in r.entry.split('{').skip(1) {
                let name = part.split('}').next().unwrap();
                assert!(r.args.iter().any(|a| a.name == name), "{}: {name}", r.id);
            }
            // Requests go through ctx, which keeps them on the recipe's own hosts, and nothing
            // is clicked, typed, sent or stored.
            let code: String = r.source().lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
            for banned in [
                " fetch(", "=fetch", "XMLHttpRequest", "WebSocket", "EventSource", "sendBeacon", "import(", "import ", "require(", "eval(", "Function(",
                ".click(", ".submit(", "dispatchEvent", "document.cookie", "localStorage", "sessionStorage", "indexedDB", "method:", "postMessage",
                "window.open", "location =", "location.href =", "createElement(",
            ] {
                assert!(!code.contains(banned), "{} uses {banned}", r.id);
            }
        }
    }

    #[test]
    fn lists_all_or_one_site() {
        assert!(find("reddit/hot").is_ok());
        let reddit = list(Some("reddit"));
        assert!(reddit.iter().all(|r| r.id.starts_with("reddit/")) && reddit.len() == 3);
        assert_eq!(list(Some("www.Reddit.com")).len(), 3);
        assert_eq!(list(None).len(), all().len());
        let e = find("reddit/nope").unwrap_err().to_string();
        assert!(e.contains("reddit/hot"), "{e}");
        assert!(find("nowhere/x").unwrap_err().to_string().contains("list_recipes"));
    }

    #[test]
    fn arguments_get_defaults_and_wrong_ones_are_refused() {
        let r = find("reddit/search").unwrap();
        let a = r.arguments(&args(json!({ "query": "cats", "limit": "5" }))).unwrap();
        assert_eq!(a["limit"], json!(5));
        assert_eq!(a["sort"], json!("relevance"));
        assert!(!a.contains_key("subreddit"));
        for (bad, says) in [
            (json!({}), "query"),
            (json!({ "query": "" }), "query"),
            (json!({ "query": "x", "limti": 3 }), "limti"),
            (json!({ "query": "x", "limit": 1000 }), "100"),
            (json!({ "query": "x", "limit": -1 }), "limit"),
            (json!({ "query": "x", "limit": "many" }), "limit"),
            (json!({ "query": { "a": 1 } }), "query"),
        ] {
            let e = r.arguments(&args(bad.clone())).unwrap_err().to_string();
            assert!(e.contains(says), "{bad}: {e}");
        }
    }

    #[test]
    fn the_entry_page_gets_encoded_arguments() {
        let r = find("google/search").unwrap();
        let a = r.arguments(&args(json!({ "query": "a&b=c /#x" }))).unwrap();
        assert_eq!(r.entry_url(&a), "https://www.google.com/search?q=a%26b%3Dc%20%2F%23x&hl=en&num=20");
    }

    #[test]
    fn only_the_declared_hosts_count_as_the_site() {
        let r = find("reddit/hot").unwrap();
        assert!(r.allows_host("www.reddit.com"));
        for other in ["reddit.com.evil.example", "evil.example", "old.reddit.com", ""] {
            assert!(!r.allows_host(other), "{other}");
        }
    }

    #[test]
    fn arguments_cannot_break_out_of_the_script() {
        let r = find("reddit/search").unwrap();
        let nasty = "\"}); alert(1); //\u{2028}</script>";
        let s = r.script(&r.arguments(&args(json!({ "query": nasty }))).unwrap(), "Work \"x\"");
        assert!(s.contains(r#""query":"\"}); alert(1); //\u2028</script>""#), "{s}");
        assert!(s.contains(r#""profileName":"Work \"x\"""#), "{s}");
    }
}
