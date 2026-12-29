//! Convert only at the viewer. A civil date is independent of the zone;
//! a timed event keeps its instant even when the wall clock repeats.
use crate::api::extension_window::{
    ExtensionCalendarActionDto as Action, ExtensionCalendarStepDto as Step,
};
use chrono::{DateTime, Datelike, Duration, Months, NaiveDate, NaiveDateTime, Timelike};
use lalia_node::sync::app_reader::dated::{Interval, Range};

const DAY: i64 = 86_400_000;

pub(super) type Month = (u16, u8);
type Parts = (u16, u8, u8, u8, u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Period {
    pub month: Month,
    pub step: Step,
    pub first: u8,
    pub last: u8,
}

impl Period {
    fn start((year, month): Month) -> Option<NaiveDate> {
        if !(1..=9999).contains(&year) {
            return None;
        }
        NaiveDate::from_ymd_opt(year.into(), month.into(), 1)
    }

    pub(super) fn whole(month: Month) -> Option<Self> {
        Self::new(month, Step::Month, 1)
    }

    fn new(month: Month, step: Step, day: u8) -> Option<Self> {
        let first = Self::start(month)?;
        let days =
            u8::try_from((first.checked_add_months(Months::new(1))? - first).num_days()).ok()?;
        let width = match step {
            Step::Month => days,
            Step::Week => 7,
            Step::Day => 1,
        };
        let first = 1 + (day.clamp(1, days) - 1) / width * width;
        Some(Self {
            month,
            step,
            first,
            last: (first + width - 1).min(days),
        })
    }

    pub(super) fn navigate(self, action: Action, today: impl FnOnce() -> Month) -> Option<Self> {
        match action {
            Action::Today => Self::whole(today()),
            Action::WholeMonth if self.step != Step::Month => Self::whole(self.month),
            Action::Narrow => {
                let step = match self.step {
                    Step::Month => Step::Week,
                    Step::Week => Step::Day,
                    Step::Day => return None,
                };
                Self::new(self.month, step, self.first)
            }
            Action::Previous | Action::Next => {
                let offset = if action == Action::Previous {
                    i64::from(self.first) - 2
                } else {
                    i64::from(self.last)
                };
                let date = Self::start(self.month)? + Duration::days(offset);
                Self::new(
                    (date.year().try_into().ok()?, date.month().try_into().ok()?),
                    self.step,
                    date.day().try_into().ok()?,
                )
            }
            Action::WholeMonth
            | Action::Create
            | Action::CreateAnyway
            | Action::Edit
            | Action::Remove => None,
        }
    }
}

fn range_in(period: Period, midnight: impl Fn(NaiveDateTime) -> Option<i64>) -> Option<Range> {
    let base = Period::start(period.month)?.and_hms_opt(0, 0, 0)?;
    let first = base + Duration::days(i64::from(period.first) - 1);
    let next = base + Duration::days(i64::from(period.last));
    let january = |year| NaiveDate::from_ymd_opt(year, 1, 1)?.and_hms_opt(0, 0, 0);
    Some(Range {
        days: Interval {
            all_day: true,
            start: first.and_utc().timestamp_millis() / DAY,
            end: next.and_utc().timestamp_millis() / DAY,
        },
        instants: Interval {
            all_day: false,
            start: midnight(first)?,
            end: midnight(next)?,
        },
        years: Interval {
            all_day: false,
            start: midnight(january(1)?)?,
            end: midnight(january(10000)?)?,
        },
    })
}

// Midnight can be skipped. Use the first representable second of the
// new date, or the following midnight if the entire date was skipped.
fn boundary(at: NaiveDateTime, resolve: impl Fn(NaiveDateTime) -> Option<i64>) -> Option<i64> {
    if let Some(value) = resolve(at) {
        return Some(value);
    }
    let mut low = 0;
    let mut high = 86_400;
    while high - low > 1 {
        let mid = (high + low) / 2;
        if resolve(at + chrono::Duration::seconds(mid)).is_some() {
            high = mid;
        } else {
            low = mid;
        }
    }
    resolve(at + chrono::Duration::seconds(high))
}

fn parts(
    value: i64,
    all_day: bool,
    local: impl Fn(DateTime<chrono::Utc>) -> NaiveDateTime,
) -> Option<Parts> {
    let time = if all_day {
        DateTime::from_timestamp_millis(value.checked_mul(DAY)?)?.naive_utc()
    } else {
        local(DateTime::from_timestamp_millis(value)?)
    };
    if !(1..=9999).contains(&time.year()) {
        return None;
    }
    Some((
        time.year().try_into().ok()?,
        time.month().try_into().ok()?,
        time.day().try_into().ok()?,
        time.hour().try_into().ok()?,
        time.minute().try_into().ok()?,
    ))
}

#[cfg(feature = "installed-extensions")]
pub(super) fn range(month: Period) -> Option<Range> {
    use chrono::{Local, TimeZone};
    range_in(month, |date| {
        boundary(date, |t| {
            Some(Local.from_local_datetime(&t).earliest()?.timestamp_millis())
        })
    })
}

#[cfg(feature = "installed-extensions")]
pub(super) fn today() -> Month {
    let today = chrono::Local::now();
    (
        today.year().try_into().unwrap_or(0),
        today.month().try_into().unwrap(),
    )
}

#[cfg(feature = "installed-extensions")]
pub(super) fn local(value: i64, all_day: bool) -> Option<Parts> {
    parts(value, all_day, |instant| {
        instant.with_timezone(&chrono::Local).naive_local()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    #[test]
    fn month_navigation_stops_at_the_limits_and_today_uses_the_viewer() {
        let today = || (2026, 9);
        let navigate = |month, action| {
            Period::whole(month)?
                .navigate(action, today)
                .map(|p| p.month)
        };
        assert_eq!(navigate((1, 1), Action::Previous), None);
        assert_eq!(navigate((9999, 12), Action::Next), None);
        assert_eq!(navigate((1, 1), Action::Today), Some(today()));
        assert_eq!(navigate((2000, 1), Action::Previous), Some((1999, 12)));
        assert_eq!(navigate((1999, 12), Action::Next), Some((2000, 1)));
        assert_eq!(navigate(today(), Action::Create), None);
    }

    #[test]
    fn short_weeks_and_days_cover_the_month_in_both_directions() {
        let today = || (2024, 2);
        let feb = Period::whole(today()).unwrap();
        let go = |p: Period, action| p.navigate(action, today).unwrap();
        let mut week = go(feb, Action::Narrow);
        let utc = |t: NaiveDateTime| Some(t.and_utc().timestamp_millis());
        let month = range_in(feb, utc).unwrap();
        let mut next = month.days.start;
        for first in [1, 8, 15, 22, 29] {
            assert_eq!((week.first, week.last), (first, (first + 6).min(29)));
            let days = range_in(week, utc).unwrap().days;
            assert_eq!(days.start, next);
            next = days.end;
            let mut day = go(week, Action::Narrow);
            for i in week.first..=week.last {
                assert_eq!((day.first, day.last), (i, i));
                assert_eq!(day.navigate(Action::Narrow, today), None);
                assert_eq!(go(day, Action::WholeMonth), feb);
                let after = go(day, Action::Next);
                assert_eq!(go(after, Action::Previous), day);
                day = after;
            }
            let after = go(week, Action::Next);
            assert_eq!(go(after, Action::Previous), week);
            week = after;
        }
        assert_eq!(next, month.days.end);
        assert_eq!((week.month, week.first), ((2024, 3), 1));
        assert_eq!(go(week, Action::Today), feb);
    }

    #[test]
    fn local_month_changes_with_the_zone_and_both_clock_changes() {
        let stamp = |month, day, hour| {
            NaiveDate::from_ymd_opt(2026, month, day)
                .unwrap()
                .and_hms_opt(hour, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis()
        };
        let spring = stamp(3, 8, 7);
        let autumn = stamp(11, 1, 6);
        let east = |t: DateTime<chrono::Utc>| {
            t.naive_utc()
                - Duration::hours(if (spring..autumn).contains(&t.timestamp_millis()) {
                    4
                } else {
                    5
                })
        };
        for (month, days, hours) in [(3, 31, -1), (11, 30, 1)] {
            let when = Period::whole((2026, month)).unwrap();
            let eastern = range_in(when, |t| {
                let utc = t.and_utc().timestamp_millis();
                Some(
                    utc + if (spring..autumn).contains(&utc) {
                        4
                    } else {
                        5
                    } * HOUR,
                )
            })
            .unwrap();
            let japan =
                range_in(when, |t| Some(t.and_utc().timestamp_millis() - 9 * HOUR)).unwrap();
            assert_eq!(eastern.days, japan.days);
            assert_eq!(
                eastern.instants.end - eastern.instants.start,
                days * DAY + hours * HOUR
            );
            let crossing = Interval {
                all_day: false,
                start: eastern.instants.start - HOUR,
                end: eastern.instants.start,
            };
            assert!(crossing.overlaps(japan.instants));
            assert!(!crossing.overlaps(eastern.instants));
            assert!(
                Interval {
                    end: crossing.end + 1,
                    ..crossing
                }
                .overlaps(eastern.instants)
            );
            assert!(
                Interval {
                    end: eastern.instants.end + DAY,
                    ..crossing
                }
                .overlaps(eastern.instants)
            );
            assert_eq!(
                parts(eastern.days.start, true, east),
                Some((2026, month, 1, 0, 0))
            );
        }
        assert_eq!(parts(spring - 1, false, east), Some((2026, 3, 8, 1, 59)));
        assert_eq!(parts(spring, false, east), Some((2026, 3, 8, 3, 0)));
        assert_eq!(
            parts(autumn, false, east),
            parts(autumn - HOUR, false, east)
        );
    }

    #[test]
    fn civil_limits_and_a_missing_midnight_are_checked_before_display() {
        let utc = |t: NaiveDateTime| Some(t.and_utc().timestamp_millis());
        let start = range_in(Period::whole((1, 1)).unwrap(), utc).unwrap();
        let end = range_in(Period::whole((9999, 12)).unwrap(), utc).unwrap();
        assert_eq!(start.instants.start, end.years.start);
        assert_eq!(end.instants.end, start.years.end);
        for invalid in [(0, 1), (10000, 1), (2000, 0), (2000, 13)] {
            assert!(Period::whole(invalid).is_none());
        }
        assert_eq!(
            parts(start.years.start, false, |t| t.naive_utc()
                - Duration::hours(1)),
            None
        );
        assert_eq!(
            parts(end.years.end - 1, false, |t| t.naive_utc()
                + Duration::hours(1)),
            None
        );
        let first = DateTime::UNIX_EPOCH.naive_utc();
        for seconds in [0, 1800, 3600, 86400] {
            let next = first + Duration::seconds(seconds);
            assert_eq!(
                boundary(first, |t| (t >= next).then(|| (t - first).num_seconds())),
                Some(seconds)
            );
        }
    }
}
