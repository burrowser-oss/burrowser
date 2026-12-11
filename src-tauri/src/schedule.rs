//! Schedule time computation for tasks.
//!
//! Pure functions over a [`Schedule`] and wall-clock times in a caller chosen
//! time zone. Nothing here reads the clock or touches storage.

use crate::i18n::{tr_in, tr_n_in};
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Weekday};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A due time within this long of now still counts as on time.
pub const ON_TIME_GRACE: Duration = Duration::minutes(2);
/// A missed due time up to this old is still run once as a catch-up.
pub const CATCH_UP_WINDOW: Duration = Duration::hours(12);
/// Allowed intervals for [`Schedule::EveryHours`]; all divide 24.
pub const EVERY_HOURS_ALLOWED: [u8; 7] = [1, 2, 3, 4, 6, 8, 12];

/// How often a task runs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Schedule {
    /// Never on its own, only when the user runs it.
    Manual,
    /// Every day at a local time.
    Daily { at: HhMm },
    /// On the given weekdays at a local time. Days serialize as 1-7, Monday = 1.
    Weekly {
        #[serde(with = "weekday_nums")]
        days: Vec<Weekday>,
        at: HhMm,
    },
    /// Every N hours, aligned to local midnight (see [`EVERY_HOURS_ALLOWED`]).
    EveryHours { hours: u8 },
}

/// A local time of day. Serializes as `"09:00"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HhMm {
    pub h: u8,
    pub m: u8,
}

impl Serialize for HhMm {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{:02}:{:02}", self.h, self.m))
    }
}

impl<'de> Deserialize<'de> for HhMm {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        let bad = || serde::de::Error::custom(format!("invalid time of day: {raw}"));
        let (h, m) = raw.split_once(':').ok_or_else(bad)?;
        let h: u8 = h.parse().map_err(|_| bad())?;
        let m: u8 = m.parse().map_err(|_| bad())?;
        if h > 23 || m > 59 {
            return Err(bad());
        }
        Ok(HhMm { h, m })
    }
}

/// Serde helper: weekdays as numbers 1-7 (Monday = 1), no chrono feature needed.
mod weekday_nums {
    use super::*;

    pub fn serialize<S: Serializer>(days: &[Weekday], s: S) -> Result<S::Ok, S::Error> {
        let nums: Vec<u8> = days.iter().map(|d| d.number_from_monday() as u8).collect();
        nums.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Weekday>, D::Error> {
        let nums = Vec::<u8>::deserialize(d)?;
        nums.into_iter()
            .map(|n| {
                if (1..=7).contains(&n) {
                    Weekday::try_from(n - 1).map_err(serde::de::Error::custom)
                } else {
                    Err(serde::de::Error::custom(format!("invalid weekday: {n}")))
                }
            })
            .collect()
    }
}

/// What to do about a task right now, given when it was last due.
#[derive(Clone, Debug, PartialEq)]
pub enum Due<Tz: TimeZone> {
    /// Nothing due since the last due time.
    NotYet,
    /// Due just now (within [`ON_TIME_GRACE`]).
    OnTime(DateTime<Tz>),
    /// Missed slightly, still inside [`CATCH_UP_WINDOW`]: run once now.
    CatchUp(DateTime<Tz>),
    /// Too old to run; only record it as missed.
    Missed(DateTime<Tz>),
}

/// First existing local instant at `time` on `date`: the earlier one in a DST
/// overlap, the next valid minute in a DST gap.
fn resolve_local<Tz: TimeZone>(tz: &Tz, date: NaiveDate, time: NaiveTime) -> Option<DateTime<Tz>> {
    let mut naive = date.and_time(time);
    for _ in 0..=180 {
        if let Some(dt) = tz.from_local_datetime(&naive).earliest() {
            return Some(dt);
        }
        naive += Duration::minutes(1);
    }
    None
}

/// Local times of day a schedule fires on `date`, ascending (weekday
/// filtering included).
fn times_on(s: &Schedule, date: NaiveDate) -> Vec<NaiveTime> {
    let hm = |h: u8, m: u8| NaiveTime::from_hms_opt(u32::from(h), u32::from(m), 0);
    match s {
        Schedule::Manual => vec![],
        Schedule::Daily { at } => hm(at.h, at.m).into_iter().collect(),
        Schedule::Weekly { days, at } => {
            if days.contains(&date.weekday()) {
                hm(at.h, at.m).into_iter().collect()
            } else {
                vec![]
            }
        }
        Schedule::EveryHours { hours } => {
            if !EVERY_HOURS_ALLOWED.contains(hours) {
                return vec![];
            }
            (0..24)
                .step_by(usize::from(*hours))
                .filter_map(|h| hm(h as u8, 0))
                .collect()
        }
    }
}

/// The next due time strictly later than `after`. `None` for `Manual` and for
/// invalid schedules.
pub fn next_due<Tz: TimeZone>(s: &Schedule, after: DateTime<Tz>) -> Option<DateTime<Tz>> {
    let tz = after.timezone();
    let start = after.naive_local().date();
    for offset in 0..=8 {
        let date = start + Duration::days(offset);
        for time in times_on(s, date) {
            if let Some(candidate) = resolve_local(&tz, date, time) {
                if candidate > after {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Decide what to do now: take the latest due time in `(last_due, now]` and
/// classify it by how long ago it was.
pub fn due_now<Tz: TimeZone>(s: &Schedule, last_due: DateTime<Tz>, now: DateTime<Tz>) -> Due<Tz> {
    // Older candidates than this cannot be the latest one for any schedule
    // (the longest gap is a week), so bound the walk.
    let floor = now.clone() - Duration::days(8);
    let mut cursor = if last_due > floor { last_due } else { floor };
    let mut latest = None;
    while let Some(t) = next_due(s, cursor) {
        if t > now {
            break;
        }
        latest = Some(t.clone());
        cursor = t;
    }
    let Some(t) = latest else {
        return Due::NotYet;
    };
    let age = now.signed_duration_since(t.clone());
    if age <= ON_TIME_GRACE {
        Due::OnTime(t)
    } else if age <= CATCH_UP_WINDOW {
        Due::CatchUp(t)
    } else {
        Due::Missed(t)
    }
}

/// The time of day in `lang`'s short clock format (like "9:00 AM").
fn clock(lang: &str, at: HhMm) -> String {
    let format = tr_in(lang, "time.short_format", &[]);
    match NaiveTime::from_hms_opt(at.h.into(), at.m.into(), 0) {
        Some(t) => t.format(&format).to_string(),
        None => format!("{:02}:{:02}", at.h, at.m),
    }
}

fn day_key(d: Weekday) -> &'static str {
    match d {
        Weekday::Mon => "scheduleText.day.mon",
        Weekday::Tue => "scheduleText.day.tue",
        Weekday::Wed => "scheduleText.day.wed",
        Weekday::Thu => "scheduleText.day.thu",
        Weekday::Fri => "scheduleText.day.fri",
        Weekday::Sat => "scheduleText.day.sat",
        Weekday::Sun => "scheduleText.day.sun",
    }
}

/// "Mondays, Wednesdays and Fridays".
fn day_list(lang: &str, days: &[Weekday]) -> String {
    let mut sorted: Vec<Weekday> = days.to_vec();
    sorted.sort_by_key(|d| d.number_from_monday());
    sorted.dedup();
    let names: Vec<String> = sorted.into_iter().map(|d| tr_in(lang, day_key(d), &[])).collect();
    match names.as_slice() {
        // a weekly schedule without days has its own sentence (see `worded`)
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => {
            let rest = rest.join(&tr_in(lang, "scheduleText.listSep", &[]));
            tr_in(lang, "scheduleText.listAnd", &[("rest", &rest), ("last", last)])
        }
    }
}

fn worded(lang: &str, prefix: &str, s: &Schedule) -> String {
    let key = |k: &str| format!("{prefix}.{k}");
    match s {
        Schedule::Manual => tr_in(lang, &key("manual"), &[]),
        Schedule::Daily { at } => tr_in(lang, &key("daily"), &[("time", &clock(lang, *at))]),
        Schedule::Weekly { days, .. } if days.is_empty() => tr_in(lang, &key("weeklyNoDays"), &[]),
        Schedule::Weekly { days, at } => tr_in(lang, &key("weekly"), &[("days", &day_list(lang, days)), ("time", &clock(lang, *at))]),
        Schedule::EveryHours { hours } => tr_n_in(lang, &key("everyHours"), i64::from(*hours), &[]),
    }
}

/// Plain-language summary for the UI, on its own: "Every day at 9:00 AM".
pub fn describe(lang: &str, s: &Schedule) -> String {
    worded(lang, "scheduleText", s)
}

/// The same inside a sentence, after "It runs": "every day at 9:00 AM".
pub fn describe_when(lang: &str, s: &Schedule) -> String {
    worded(lang, "scheduleWhen", s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use chrono_tz::America::New_York;
    use chrono_tz::Asia::Shanghai;
    use chrono::Offset;
    use chrono_tz::Tz;

    fn at(tz: Tz, y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Tz> {
        tz.from_local_datetime(
            &NaiveDate::from_ymd_opt(y, mo, d)
                .unwrap()
                .and_hms_opt(h, mi, s)
                .unwrap(),
        )
        .earliest()
        .unwrap()
    }

    fn hm(h: u8, m: u8) -> HhMm {
        HhMm { h, m }
    }

    // 2026-12-07 is a Monday.
    #[test]
    fn daily_next() {
        let s = Schedule::Daily { at: hm(9, 0) };
        assert_eq!(
            next_due(&s, at(Shanghai, 2026, 12, 7, 8, 59, 0)),
            Some(at(Shanghai, 2026, 12, 7, 9, 0, 0))
        );
        assert_eq!(
            next_due(&s, at(Shanghai, 2026, 12, 7, 9, 0, 0)),
            Some(at(Shanghai, 2026, 12, 8, 9, 0, 0))
        );
        assert_eq!(next_due(&Schedule::Manual, at(Shanghai, 2026, 12, 7, 9, 0, 0)), None);
    }

    #[test]
    fn weekly_next() {
        let s = Schedule::Weekly {
            days: vec![Weekday::Mon, Weekday::Thu],
            at: hm(18, 30),
        };
        // Thursday 2026-12-10 18:31 -> Monday 2026-12-14 18:30.
        assert_eq!(
            next_due(&s, at(New_York, 2026, 12, 10, 18, 31, 0)),
            Some(at(New_York, 2026, 12, 14, 18, 30, 0))
        );
        // Monday 18:30 sharp -> Thursday.
        assert_eq!(
            next_due(&s, at(New_York, 2026, 12, 7, 18, 30, 0)),
            Some(at(New_York, 2026, 12, 10, 18, 30, 0))
        );
    }

    #[test]
    fn every_hours_aligned() {
        let s = Schedule::EveryHours { hours: 6 };
        assert_eq!(
            next_due(&s, at(Shanghai, 2026, 12, 7, 7, 10, 0)),
            Some(at(Shanghai, 2026, 12, 7, 12, 0, 0))
        );
        assert_eq!(
            next_due(&s, at(Shanghai, 2026, 12, 7, 18, 0, 0)),
            Some(at(Shanghai, 2026, 12, 8, 0, 0, 0))
        );
        assert_eq!(
            next_due(&Schedule::EveryHours { hours: 5 }, at(Shanghai, 2026, 12, 7, 7, 10, 0)),
            None
        );
    }

    #[test]
    fn catch_up_once_after_sleep() {
        let s = Schedule::Daily { at: hm(9, 0) };
        let last = at(Shanghai, 2026, 12, 7, 9, 0, 0);
        // Wednesday evening: only the most recent due (Wednesday), not Tuesday.
        assert_eq!(
            due_now(&s, last, at(Shanghai, 2026, 12, 9, 20, 0, 0)),
            Due::CatchUp(at(Shanghai, 2026, 12, 9, 9, 0, 0))
        );
        // Thursday 08:00: Wednesday 09:00 is 23 h ago, outside the window.
        assert_eq!(
            due_now(&s, last, at(Shanghai, 2026, 12, 10, 8, 0, 0)),
            Due::Missed(at(Shanghai, 2026, 12, 9, 9, 0, 0))
        );
        assert_eq!(
            due_now(&s, last, at(Shanghai, 2026, 12, 10, 23, 0, 0)),
            Due::Missed(at(Shanghai, 2026, 12, 10, 9, 0, 0))
        );
        assert_eq!(
            due_now(&s, last, at(Shanghai, 2026, 12, 8, 8, 0, 0)),
            Due::NotYet
        );
        assert_eq!(
            due_now(&Schedule::Manual, last, at(Shanghai, 2026, 12, 8, 8, 0, 0)),
            Due::NotYet
        );
    }

    #[test]
    fn on_time_within_grace() {
        let s = Schedule::Daily { at: hm(9, 0) };
        let last = at(Shanghai, 2026, 12, 6, 9, 0, 0);
        let due = at(Shanghai, 2026, 12, 7, 9, 0, 0);
        assert_eq!(
            due_now(&s, last, at(Shanghai, 2026, 12, 7, 9, 1, 30)),
            Due::OnTime(due)
        );
        assert_eq!(
            due_now(&s, last, at(Shanghai, 2026, 12, 7, 9, 3, 0)),
            Due::CatchUp(due)
        );
    }

    #[test]
    fn dst_gap_and_overlap() {
        // Spring forward: 2027-03-14 02:30 does not exist in New York.
        let s = Schedule::Daily { at: hm(2, 30) };
        assert_eq!(
            next_due(&s, at(New_York, 2027, 3, 13, 12, 0, 0)),
            Some(at(New_York, 2027, 3, 14, 3, 0, 0))
        );
        // Fall back: 2027-11-07 01:30 happens twice, the earlier one wins.
        let s = Schedule::Daily { at: hm(1, 30) };
        let first = next_due(&s, at(New_York, 2027, 11, 6, 12, 0, 0)).unwrap();
        assert_eq!(first, at(New_York, 2027, 11, 7, 1, 30, 0));
        assert_eq!(first.offset().fix().local_minus_utc(), -4 * 3600);
        assert_eq!(
            next_due(&s, first),
            Some(at(New_York, 2027, 11, 8, 1, 30, 0))
        );
    }

    #[test]
    fn describe_copy() {
        assert_eq!(describe("en", &Schedule::Daily { at: hm(9, 0) }), "Every day at 9:00 AM");
        assert_eq!(
            describe("en", &Schedule::Weekly {
                days: vec![Weekday::Thu, Weekday::Mon],
                at: hm(18, 30)
            }),
            "Mondays and Thursdays at 6:30 PM"
        );
        assert_eq!(
            describe("en", &Schedule::Weekly {
                days: vec![Weekday::Mon, Weekday::Wed, Weekday::Fri],
                at: hm(12, 0)
            }),
            "Mondays, Wednesdays and Fridays at 12:00 PM"
        );
        assert_eq!(describe("en", &Schedule::Daily { at: hm(0, 5) }), "Every day at 12:05 AM");
        assert_eq!(describe("en", &Schedule::EveryHours { hours: 6 }), "Every 6 hours");
        assert_eq!(describe("en", &Schedule::Manual), "Only when you run it");
        assert_eq!(describe("en", &Schedule::EveryHours { hours: 1 }), "Every hour");
        assert_eq!(describe_when("en", &Schedule::Daily { at: hm(9, 0) }), "every day at 9:00 AM");
        assert_eq!(describe_when("en", &Schedule::EveryHours { hours: 1 }), "every hour");
        assert_eq!(describe_when("en", &Schedule::EveryHours { hours: 6 }), "every 6 hours");
        assert_eq!(describe_when("en", &Schedule::Manual), "only when you run it");
        assert_eq!(
            describe_when("en", &Schedule::Weekly { days: vec![Weekday::Thu, Weekday::Mon], at: hm(18, 30) }),
            "Mondays and Thursdays at 6:30 PM"
        );
        // no day picked: a sentence of its own, not "No days at 9:00 AM"
        assert_eq!(describe("en", &Schedule::Weekly { days: vec![], at: hm(9, 0) }), "No days picked");
        assert_eq!(describe_when("en", &Schedule::Weekly { days: vec![], at: hm(9, 0) }), "on no day");
    }

    #[test]
    fn serde_shape() {
        let s = Schedule::Weekly {
            days: vec![Weekday::Mon, Weekday::Sun],
            at: hm(9, 0),
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"kind": "weekly", "days": [1, 7], "at": "09:00"})
        );
        assert_eq!(serde_json::from_value::<Schedule>(v).unwrap(), s);
        let e = Schedule::EveryHours { hours: 4 };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            serde_json::json!({"kind": "everyHours", "hours": 4})
        );
        assert_eq!(
            serde_json::to_value(Schedule::Manual).unwrap(),
            serde_json::json!({"kind": "manual"})
        );
        assert!(serde_json::from_str::<HhMm>("\"24:00\"").is_err());
    }
}
