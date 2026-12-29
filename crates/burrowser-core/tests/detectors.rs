// Port of test/detectors.test.ts.
use burrowser_core::detectors::{classify, PageSnapshot};
use burrowser_core::HandoffKind;

fn base() -> PageSnapshot {
    PageSnapshot {
        url: "https://example.com/".into(),
        title: "Example".into(),
        frame_urls: vec![],
        has_visible_password: false,
        has_card_field: false,
    }
}

#[test]
fn detects_captcha_frames() {
    for u in [
        "https://challenges.cloudflare.com/cdn-cgi/x",
        "https://www.google.com/recaptcha/api2/anchor",
        "https://newassets.hcaptcha.com/captcha",
        "https://geo.captcha-delivery.com/captcha/?x=1",
        "https://client-api.arkoselabs.com/fc/gt2",
    ] {
        let s = PageSnapshot { frame_urls: vec!["about:blank".into(), u.into()], ..base() };
        assert_eq!(classify(&s), Some(HandoffKind::Captcha), "{u}");
    }
}

#[test]
fn detects_the_cloudflare_interstitial_title() {
    let s = PageSnapshot { title: "Just a moment...".into(), ..base() };
    assert_eq!(classify(&s), Some(HandoffKind::Captcha));
}

#[test]
fn detects_payment_by_card_field() {
    let s = PageSnapshot { has_card_field: true, ..base() };
    assert_eq!(classify(&s), Some(HandoffKind::Payment));
}

#[test]
fn detects_payment_by_url_path_case_insensitive() {
    let a = PageSnapshot { url: "https://shop.com/Checkout/step1".into(), ..base() };
    let b = PageSnapshot { url: "https://shop.com/user/PAYMENT".into(), ..base() };
    assert_eq!(classify(&a), Some(HandoffKind::Payment));
    assert_eq!(classify(&b), Some(HandoffKind::Payment));
}

#[test]
fn does_not_match_checkout_in_host_or_query() {
    let s = PageSnapshot { url: "https://checkout.example.com/?next=/payment".into(), ..base() };
    assert_eq!(classify(&s), None);
}

#[test]
fn detects_login_from_a_visible_password_field_only() {
    let s = PageSnapshot { has_visible_password: true, ..base() };
    assert_eq!(classify(&s), Some(HandoffKind::Login));
}

#[test]
fn captcha_wins_over_payment_and_login() {
    let s = PageSnapshot {
        title: "Just a moment...".into(),
        has_card_field: true,
        has_visible_password: true,
        ..base()
    };
    assert_eq!(classify(&s), Some(HandoffKind::Captcha));
}

#[test]
fn payment_wins_over_login() {
    let s = PageSnapshot { has_card_field: true, has_visible_password: true, ..base() };
    assert_eq!(classify(&s), Some(HandoffKind::Payment));
}

#[test]
fn returns_none_for_a_plain_page() {
    assert_eq!(classify(&base()), None);
}

#[test]
fn unparsable_url_is_not_payment() {
    let s = PageSnapshot { url: "not a url /checkout".into(), ..base() };
    assert_eq!(classify(&s), None);
}

#[test]
fn posting_words_match_whole_words_case_insensitive() {
    use burrowser_core::detectors::{posting_word, posting_word_in, POSTING_WORDS};
    for (label, want) in [
        ("Post", Some("post")),
        ("POST", Some("post")),
        ("Reply all", Some("reply")),
        ("Send message", Some("send")),
        ("Tweet", Some("tweet")),
        ("Share this", Some("share")),
        ("Add a comment", Some("comment")),
        ("submit", Some("submit")),
        ("Publish now!", Some("publish")),
        ("发布", Some("发布")),
        ("立即发送", Some("发送")),
        ("发表评论", Some("发表")),
        ("回复", Some("回复")),
        ("Posts", None),
        ("Sender", None),
        ("Compose", None),
        ("Repost", Some("repost")),
        ("Retweet", Some("retweet")),
        ("Quote", Some("quote")),
        ("Quote Tweet", Some("tweet")),
        ("转发", Some("转发")),
        ("Quotes", None),
        ("Send code", None),
        ("Send verification email", None),
        ("Submit OTP", None),
        ("发送验证码", None),
        ("查看回复", None),
        ("展开评论", None),
        ("收起回复", None),
        ("3 条评论", None),
        ("12条回复", None),
        ("查看 3 条回复", None),
        ("回复 3 条评论", Some("回复")),
        ("Postcode", None),
        ("Next", None),
        ("", None),
    ] {
        assert_eq!(posting_word(label), want, "{label:?}");
    }
    assert_eq!(posting_word_in(&["Open menu".into(), "Send".into()]), Some("send"));
    assert_eq!(posting_word_in(&[]), None);
    assert_eq!(posting_word_in(&["Send".into(), "Send code".into()]), None, "a marker in any label wins");
    assert_eq!(POSTING_WORDS.len(), 17);
}
