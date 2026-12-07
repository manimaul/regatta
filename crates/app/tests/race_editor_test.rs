//! Tests of the race editor's class rows in `crates/app/src/routes/races.rs`.
#![cfg(not(target_arch = "wasm32"))]

use jiff::civil::{date, time};
use jiff::{SignedDuration, Timestamp};
use regatta_app::routes::races::ClassScheduleDraft;
use regatta_common::{Bracket, ClassSchedule, RaceClass, RaceClassBrackets};

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn class(id: i64, bracket_ids: &[i64]) -> RaceClassBrackets {
    RaceClassBrackets {
        race_class: RaceClass {
            id,
            name: format!("Class {id}"),
            ..RaceClass::default()
        },
        brackets: bracket_ids
            .iter()
            .map(|&id| Bracket {
                id,
                ..Bracket::default()
            })
            .collect(),
    }
}

fn bracket_ids(draft: &ClassScheduleDraft) -> Vec<i64> {
    draft.brackets.iter().map(|b| b.id).collect()
}

#[test]
fn a_class_with_one_bracket_selects_it() {
    let mut draft = ClassScheduleDraft::new(1);
    draft.select_class(Some(class(7, &[70])));
    assert_eq!(draft.race_class.as_ref().map(|c| c.id), Some(7));
    assert_eq!(bracket_ids(&draft), vec![70]);
}

#[test]
fn a_class_with_several_brackets_selects_none() {
    let mut draft = ClassScheduleDraft::new(1);
    draft.select_class(Some(class(7, &[70, 71])));
    assert!(draft.brackets.is_empty());
    draft.select_class(Some(class(8, &[])));
    assert!(draft.brackets.is_empty());
}

#[test]
fn changing_the_class_drops_the_previous_brackets() {
    let mut draft = ClassScheduleDraft::new(1);
    draft.select_class(Some(class(7, &[70])));
    draft.select_class(Some(class(8, &[80, 81])));
    assert_eq!(draft.race_class.as_ref().map(|c| c.id), Some(8));
    assert!(draft.brackets.is_empty());
}

#[test]
fn class_schedule_puts_the_start_on_the_race_date() {
    let mut draft = ClassScheduleDraft::new(1);
    let limit = SignedDuration::from_hours(2);
    assert!(
        draft.class_schedule(date(2026, 6, 17), limit).is_none(),
        "no class picked"
    );
    draft.select_class(Some(class(7, &[70])));
    draft.start = time(18, 5, 0, 0);
    let cs = draft.class_schedule(date(2026, 6, 17), limit).unwrap();
    assert_eq!(cs.race_class.id, 7);
    assert_eq!(cs.brackets.len(), 1);
    assert_eq!(cs.start_date, ts("2026-06-18T01:05:00Z"));
    assert_eq!(cs.end_date, ts("2026-06-18T03:05:00Z"));
    assert!(draft
        .class_schedule(date(2026, 6, 17), SignedDuration::ZERO)
        .is_none());
}

#[test]
fn a_saved_class_keeps_its_start_time_of_day() {
    let saved = ClassSchedule {
        race_class: class(7, &[]).race_class,
        start_date: ts("2026-06-18T01:05:00Z"),
        end_date: ts("2026-06-18T03:05:00Z"),
        ..ClassSchedule::default()
    };
    let draft = ClassScheduleDraft::from_schedule(1, &saved);
    assert_eq!(draft.start, time(18, 5, 0, 0));
    let limit = SignedDuration::from_hours(2);
    assert_eq!(
        draft.class_schedule(date(2026, 6, 17), limit).unwrap(),
        saved
    );
}
