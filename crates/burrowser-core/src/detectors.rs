//! Classifies a page as needing a person: captcha, payment or login; and the posting gate's
//! check of what an agent is about to click.
use serde::{Deserialize, Serialize};

use crate::types::HandoffKind;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageSnapshot {
    pub url: String,
    pub title: String,
    pub frame_urls: Vec<String>,
    pub has_visible_password: bool,
    pub has_card_field: bool,
}

const CAPTCHA_FRAME_MARKERS: [&str; 5] = [
    "challenges.cloudflare.com",
    "google.com/recaptcha",
    "hcaptcha.com",
    "arkoselabs.com",
    "captcha-delivery.com",
];

fn path_of(url: &str) -> String {
    url::Url::parse(url).map(|u| u.path().to_string()).unwrap_or_default()
}

pub fn classify(s: &PageSnapshot) -> Option<HandoffKind> {
    if s.frame_urls.iter().any(|u| CAPTCHA_FRAME_MARKERS.iter().any(|m| u.contains(m))) {
        return Some(HandoffKind::Captcha);
    }
    if s.title == "Just a moment..." {
        return Some(HandoffKind::Captcha);
    }
    let path = path_of(&s.url).to_lowercase();
    if s.has_card_field || path.contains("checkout") || path.contains("payment") {
        return Some(HandoffKind::Payment);
    }
    if s.has_visible_password {
        return Some(HandoffKind::Login);
    }
    None
}

/// Page-side part of the snapshot, evaluated in the main frame's isolated world. Iframe `src` values are
/// collected too, so that cross-origin captcha frames are seen without attaching to them.
pub const SNAPSHOT_SCRIPT: &str = r#"(() => {
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    const st = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && st.visibility !== 'hidden' && st.display !== 'none';
  };
  const any = (sel) => Array.from(document.querySelectorAll(sel)).some(visible);
  return {
    url: location.href,
    title: document.title,
    hasVisiblePassword: any('input[type=password]'),
    hasCardField: any('input[autocomplete^="cc-"]'),
    iframeSrcs: Array.from(document.querySelectorAll('iframe')).map((f) => f.src).filter(Boolean),
  };
})()"#;

/// Words that mark a control as posting or sending something (posting gate). English words match
/// as whole words, case-insensitive ("Post", "Reply all", "Quote"; not "Posts" or "Sender");
/// Chinese words match inside the label unless they only open a list or count items (see
/// `CHINESE_NOT_POSTING_BEFORE`, "3 条评论"). This list is the only place they are kept.
pub const POSTING_WORDS: &[&str] = &[
    "post", "publish", "tweet", "reply", "send", "share", "comment", "submit", "repost", "retweet", "quote", "发布", "发送",
    "发表", "回复", "评论", "转发",
];

/// A control whose labels contain one of these sends a code (login, verification), not a post:
/// "Send code", "Submit OTP", "发送验证码". English whole words, case-insensitive; Chinese inside.
pub const NOT_POSTING_MARKERS: &[&str] = &["code", "verification", "otp", "验证码"];

/// A Chinese posting word right after one of these only opens or folds a list ("查看回复").
pub const CHINESE_NOT_POSTING_BEFORE: &[&str] = &["查看", "展开", "收起"];

fn words_of(lower: &str) -> Vec<&str> {
    lower.split(|c: char| !c.is_alphanumeric() || !c.is_ascii()).filter(|w| !w.is_empty()).collect()
}

fn has_marker(lower: &str) -> bool {
    let words = words_of(lower);
    NOT_POSTING_MARKERS.iter().any(|m| if m.is_ascii() { words.contains(m) } else { lower.contains(m) })
}

// True if some occurrence of the Chinese word `w` in `label` is an action, not "查看回复" or a
// count like "3 条评论" / "12条回复".
fn chinese_action(label: &str, w: &str) -> bool {
    label.match_indices(w).any(|(i, _)| {
        let before = &label[..i];
        if CHINESE_NOT_POSTING_BEFORE.iter().any(|p| before.ends_with(p)) {
            return false;
        }
        let rest = before.trim_end();
        let Some(rest) = rest.strip_suffix('条') else { return true };
        !rest.trim_end().ends_with(|c: char| c.is_ascii_digit())
    })
}

fn posting_word_unchecked(lower: &str) -> Option<&'static str> {
    let words = words_of(lower);
    POSTING_WORDS.iter().copied().find(|w| if w.is_ascii() { words.contains(w) } else { chinese_action(lower, w) })
}

/// The posting word in a control's label, if any (`None` for code / verification labels).
pub fn posting_word(label: &str) -> Option<&'static str> {
    let lower = label.to_lowercase();
    if has_marker(&lower) {
        return None;
    }
    posting_word_unchecked(&lower)
}

/// The first posting word in any of a control's labels. A code / verification marker in any of
/// them (e.g. aria-label "Send", text "Send code") means the control is not a post.
pub fn posting_word_in(labels: &[String]) -> Option<&'static str> {
    let lower: Vec<String> = labels.iter().map(|l| l.to_lowercase()).collect();
    if lower.iter().any(|l| has_marker(l)) {
        return None;
    }
    lower.iter().find_map(|l| posting_word_unchecked(l))
}

/// Labels of the element a selector names and of the control around it (button, role=button,
/// submit/button input): aria-label, aria-labelledby, title, value, alt of images inside, and the
/// text. Evaluated in the isolated world. `null` when the selector matches nothing.
pub const ACTION_LABELS_FN: &str = r#"((selector) => {
  let el;
  try { el = document.querySelector(selector); } catch (e) { return null; }
  if (!el) return null;
  const control = el.closest('button, [role=button], input[type=submit], input[type=button], input[type=image]') || el;
  const out = [];
  for (const n of new Set([el, control])) {
    const a = n.getAttribute('aria-label'); if (a) out.push(a);
    const by = n.getAttribute('aria-labelledby');
    if (by) for (const id of by.split(/\s+/)) { const t = document.getElementById(id); if (t) out.push(t.textContent || ''); }
    const t = n.getAttribute('title'); if (t) out.push(t);
    if (n instanceof HTMLInputElement && n.value) out.push(n.value);
    for (const img of n.querySelectorAll('img[alt]')) out.push(img.alt);
    const text = (n.innerText || n.textContent || '').trim().slice(0, 200);
    if (text) out.push(text);
  }
  return out;
})"#;
