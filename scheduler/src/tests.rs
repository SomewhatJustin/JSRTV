use super::*;
use serde_json::{json, Value};

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::Mutex};
use tokio::sync::{mpsc, oneshot, watch};

const M: i64 = 60_000;

struct Cache(PathBuf);
impl Cache {
    fn new() -> Self {
        Self(
            std::env::temp_dir()
                .join(uuid::Uuid::new_v4().to_string())
                .join("schedule.json"),
        )
    }
}
impl Drop for Cache {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0.parent().unwrap());
    }
}
fn channels() -> Vec<String> {
    vec!["ABC".into(), "FOX".into(), "CBS".into()]
}

#[test]
fn public_view_excludes_control_data_and_preserves_optional_fields() {
    let mut s = fixture(json!([game("FOX", "NFL Football", 0, 180)]));
    s["scores"]["FOX0"] =
        json!({"title":"Buffalo at Chicago","checked":123,"detail":"2nd","eventId":"PRIVATE"});
    let (public, control) = views(&s, &decide(&s, 0), 0, &channels());
    let now = json!({"network":"FOX","station":"KTBC","channel":"7.1","title":"Buffalo at Chicago","start":0,"end":180*M,"sport":"NFL"});
    let mut planned = now.clone();
    planned["join"] = json!(0);
    planned["current"] = json!(true);
    assert_eq!(
        public,
        json!({"now":now,"plan":[planned],"reason":"playing","manual":false,"updated":0})
    );
    assert_eq!(control["checked"], 123);
    assert!(control.get("manual").is_none());
    assert_eq!(
        control["channels"][0],
        json!({"network":"ABC","station":"KVUE","channel":"24.1","title":"Local programming"})
    );
    assert_eq!(control["channels"][1]["detail"], "2nd");
    assert!(!control.to_string().contains("PRIVATE"));
    s["manual"] = json!("CBS");
    s["partial"] = json!(true);
    let (public, control) = views(&s, &decide(&s, 0), 0, &channels());
    assert_eq!(public["now"]["station"], "KEYE");
    assert_eq!(public["manual"], true);
    assert_eq!(public["partial"], true);
    assert_eq!(control["manual"], "CBS");
    assert!(control.get("checked").is_none());
    assert!(public["plan"][0].get("current").is_none());
}

#[test]
fn save_and_restart_keep_seed_lock_and_override_but_not_unavailable_channels() {
    let cache = Cache::new();
    let (tx, rx) = watch::channel((Value::Null, Value::Null));
    let calls = Mutex::new(Vec::new());
    let tune = |n: &str| calls.lock().unwrap().push(n.to_owned());
    let open = || Controller::open(&cache.0, channels(), tx.clone(), &tune).unwrap();
    let mut c = open();
    let seed = c.state["seed"].clone();
    assert!(uuid::Uuid::parse_str(seed.as_str().unwrap()).is_ok());
    c.state["listings"] = json!([game("FOX", "A", 0, 1), game("NBC", "B", 0, 1)]);
    c.state["scores"]["FOX0"] = json!({"state":"live","checked":0});
    c.save().unwrap();
    let mut c = open();
    c.select(0).unwrap();
    c.select(1).unwrap();
    assert_eq!(*calls.lock().unwrap(), ["FOX"]);
    assert_eq!(
        fs::metadata(&cache.0).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut c = open();
    assert_eq!(c.state["seed"], seed);
    assert_eq!(listings(&c.state).len(), 1);
    c.select(5 * M).unwrap();
    assert_eq!(rx.borrow().0["reason"], "stale");
    assert!(!c.command("NBC", 0).unwrap());
    assert!(c.command("CBS", 0).unwrap());
    let mut c = open();
    assert_eq!(c.state["manual"], "CBS");
    assert!(c.state["held"].is_null());
    c.select(0).unwrap();
    assert_eq!(rx.borrow().0["reason"], "manual");
    assert!(c.command("auto", 0).unwrap());
    assert_eq!(open().state["held"]["id"], "FOX0");
    assert_eq!(rx.borrow().1["manual"], Value::Null);
    fs::write(&cache.0, "{").unwrap();
    assert!(Controller::open(&cache.0, channels(), tx, &tune).is_err());
}

#[test]
fn guide_retry_times_filter_and_preserve_cache_and_held_score_request() {
    let cache = Cache::new();
    let (tx, _) = watch::channel((Value::Null, Value::Null));
    let mut c = Controller::open(&cache.0, channels(), tx, |_| {}).unwrap();
    let guide = vec![
        game("NBC", "D", 0, 180),
        game("FOX", "A", 0, 180),
        game("CBS", "B", 20, 200),
        json!({"network":"ABC","end":200*M}),
    ];
    assert_eq!(c.guide(0, Ok((guide.clone(), false))), 40 * M);
    assert_eq!(listings(&c.state).len(), 3);
    assert_eq!(c.guide(M, Ok((guide, true))), 6 * M);
    assert_eq!(c.guide(6 * M, Err(anyhow::anyhow!("offline"))), 8 * M);
    assert_eq!(c.state["updated"], M);
    assert_eq!(c.state["partial"], true);
    c.state["held"] = game("FOX", "A", 0, 180);
    let early = c.score_requests(0);
    assert_eq!(
        early.len(),
        2,
        "a duplicate held slot breaks one-to-one matching"
    );
    assert_eq!(
        early
            .iter()
            .filter(|p| p["held"] == true && p["id"] == "FOX0")
            .count(),
        1
    );
    let active = c.score_requests(180 * M);
    assert_eq!(active.len(), 2);
    assert_eq!(active[0]["id"], "CBS20");
    assert_eq!(active[1]["held"], true);
    assert!(c.state["held"].get("held").is_none());
}

#[tokio::test]
async fn cold_start_refreshes_before_first_tune_then_serves_until_disconnect() {
    let cache = Cache::new();
    let (tx, mut rx) = watch::channel((Value::Null, Value::Null));
    let (send, commands) = mpsc::channel::<(String, oneshot::Sender<bool>)>(1);
    let calls = Mutex::new(Vec::new());
    let c = Controller::open(&cache.0, channels(), tx, |n| {
        calls.lock().unwrap().push(n.to_owned())
    })
    .unwrap();
    let guide = async |at: i64, previous: &[Value]| {
        assert!(previous.is_empty());
        let mut game = game("FOX", "NFL Football", 0, 180);
        game["start"] = at.into();
        game["end"] = (at + 180 * M).into();
        Ok((vec![game], true))
    };
    let scores = async |slots: &[Value], prior: &Value, at: i64| {
        assert_eq!(slots.len(), 1);
        assert_eq!(prior, &json!({}));
        json!({"FOX0":{"checked":at,"title":"Dallas at Seattle","state":"live"}})
    };
    let operator = async move {
        rx.changed().await.unwrap();
        assert_eq!(rx.borrow().0["now"]["title"], "Dallas at Seattle");
        assert_eq!(rx.borrow().0["partial"], true);
        let (reply, ack) = oneshot::channel();
        send.send(("ABC".into(), reply)).await.unwrap();
        assert!(ack.await.unwrap());
        assert_eq!(rx.borrow().1["manual"], "ABC");
    };
    let (result, ()) = time::timeout(Duration::from_secs(3), async {
        tokio::join!(drive(c, commands, guide, scores), operator)
    })
    .await
    .unwrap();
    result.unwrap();
    assert_eq!(*calls.lock().unwrap(), ["FOX", "ABC"]);
    let saved: Value = serde_json::from_slice(&fs::read(&cache.0).unwrap()).unwrap();
    assert_eq!(saved["manual"], "ABC");
    assert_eq!(saved["scores"]["FOX0"]["state"], "live");
}

#[tokio::test]
async fn scheduler_is_spawnable_and_requires_the_default_affiliate() {
    let (view, _) = watch::channel((Value::Null, Value::Null));
    let (_send, commands) = mpsc::channel(1);
    let result = tokio::spawn(run(vec!["FOX".into()], view, commands, |_| {
        panic!("unexpected tune")
    }))
    .await
    .unwrap();
    assert!(result.unwrap_err().to_string().contains("KVUE"));
}

#[tokio::test]
async fn cached_manual_tunes_and_accepts_commands_while_provider_is_pending() {
    let cache = Cache::new();
    let (tx, mut rx) = watch::channel((Value::Null, Value::Null));
    let calls = Mutex::new(Vec::new());
    let mut c = Controller::open(&cache.0, channels(), tx, |n| {
        calls.lock().unwrap().push(n.to_owned())
    })
    .unwrap();
    c.state["manual"] = json!("CBS");
    let (send, commands) = mpsc::channel::<(String, oneshot::Sender<bool>)>(1);
    let operator = async move {
        rx.changed().await.unwrap();
        assert_eq!(rx.borrow().1["manual"], "CBS");
        for (network, valid, expected) in [
            ("tuner0", false, "CBS"),
            ("FOX", true, "FOX"),
            ("auto", true, "ABC"),
        ] {
            let (reply, ack) = oneshot::channel();
            send.send((network.to_owned(), reply)).await.unwrap();
            assert_eq!(ack.await.unwrap(), valid);
            assert_eq!(rx.borrow().0["now"]["network"], expected);
        }
    };
    let guide = async |_: i64, _: &[Value]| std::future::pending().await;
    let scores = async |_: &[Value], _: &Value, _: i64| panic!("unexpected score refresh");
    let (done, ()) = time::timeout(Duration::from_secs(3), async {
        tokio::join!(drive(c, commands, guide, scores), operator)
    })
    .await
    .unwrap();
    done.unwrap();
    assert_eq!(*calls.lock().unwrap(), ["CBS", "FOX", "ABC"]);
}

fn game(network: &str, title: &str, start: i64, end: i64) -> Value {
    json!({"id":format!("{network}{start}"), "network":network, "series":"NFL Football", "title":title,
           "sport":"NFL", "tier":5, "league":"football/nfl", "start":start*M, "end":end*M})
}
fn fixture(listings: Value) -> Value {
    json!({"listings":listings,"scores":{},"seed":"seed","updated":0})
}

#[test]
fn priority_uses_tier_then_texas_dallas_nfl_college_and_score_title() {
    let mut texas = game("ABC", "Oklahoma vs. Texas", 0, 180);
    texas["league"] = json!("football/college-football");
    let mut college = texas.clone();
    college["title"] = json!("Texas A&M at Texas Tech");
    let mut volleyball = game("NBC", "Texas Longhorns at Nebraska", 0, 180);
    volleyball["tier"] = json!(2);
    volleyball["league"] = json!("volleyball/womens-college-volleyball");
    let lineup = [
        volleyball,
        college,
        game("FOX", "Bears at Packers", 0, 180),
        game("CBS", "Dallas Cowboys at New Orleans Saints", 0, 180),
        texas,
    ];
    for n in 1..=lineup.len() {
        let s = fixture(json!(lineup[..n]));
        assert_eq!(decide(&s, 0).held, Some(&lineup[n - 1]));
    }
    let mut s = fixture(json!([lineup[2], game("CBS", "NFL Football", 0, 180)]));
    assert_eq!(decide(&s, 0).network, "FOX");
    s["scores"]["CBS0"] = json!({"title":"Dallas at Seattle"});
    assert_eq!(decide(&s, 0).network, "CBS");
}

#[test]
fn rating_spread_and_js_seed_lottery_are_not_order_dependent() {
    let mut s = fixture(json!([game("FOX", "A", 0, 180), game("CBS", "B", 0, 180)]));
    assert_eq!(decide(&s, 0).network, "FOX");
    s["listings"].as_array_mut().unwrap().reverse();
    assert_eq!(decide(&s, 0).network, "FOX");
    s["seed"] = json!("consistent");
    assert_eq!(decide(&s, 0).network, "CBS");
    s["scores"] =
        json!({"FOX0":{"records":[0.9,0.2],"spread":10},"CBS0":{"records":[0.6,0.6],"spread":3}});
    assert_eq!(decide(&s, 0).network, "CBS");
    s["scores"]["FOX0"]["records"] = json!([0.9, 0.8]);
    assert_eq!(decide(&s, 0).network, "FOX");
    s["scores"]["FOX0"]["records"] = json!([null, null]);
    s["seed"] = json!("seed");
    assert_eq!(decide(&s, 0).network, "CBS");
    s["listings"][0]["league"] = json!("hockey/nhl");
    s["listings"][1]["league"] = json!("basketball/wnba");
    assert_eq!(decide(&s, 0).network, "FOX");
}

#[test]
fn hold_survives_guide_loss_overtime_and_final_delay() {
    let mut s = fixture(json!([game("CBS", "B", 0, 180)]));
    s["held"] = game("FOX", "A", 0, 10);
    assert_eq!(decide(&s, 10 * M).reason, "unconfirmed");
    assert_eq!(decide(&s, 30 * M).network, "CBS");
    s["scores"]["FOX0"] = json!({"state":"live","checked":12*M});
    assert_eq!(decide(&s, 15 * M).reason, "overtime");
    assert_eq!(decide(&s, 15 * M + 1).reason, "stale");
    s["scores"]["FOX0"]["state"] = json!("final");
    assert_eq!(decide(&s, 13 * M - 1).reason, "final");
    assert_eq!(decide(&s, 13 * M).network, "CBS");
    s["scores"]["FOX0"]["state"] = json!("canceled");
    assert_eq!(decide(&s, 0).network, "CBS");
}

#[test]
fn project_overlaps_gaps_and_cancellations() {
    let mut s = fixture(json!([
        game("FOX", "A", 0, 180),
        game("CBS", "B", 90, 270),
        game("ABC", "C", 30, 150),
        game("FOX", "D", 300, 480),
        game("NBC", "E", 500, 700)
    ]));
    s["scores"]["FOX300"] = json!({"state":"canceled"});
    let plan = project(&s, &decide(&s, M), M);
    assert_eq!(
        plan.iter()
            .map(|p| (&p["network"], &p["join"]))
            .map(|(n, j)| (n.as_str().unwrap(), j.as_i64().unwrap()))
            .collect::<Vec<_>>(),
        [("FOX", 0), ("CBS", 180 * M), ("NBC", 500 * M)]
    );
    assert_eq!(plan[0]["current"], true);
    assert!(plan[1].get("current").is_none());
}

#[test]
fn pregame_requires_recent_start_and_never_breaks_lock() {
    let mut s = fixture(
        json!([game("FOX","A",0,180),game("CBS","Dallas at Seattle",15,200),{"network":"CBS","title":"Kickoff","start":0,"end":15*M}]),
    );
    assert_eq!(decide(&s, -1).reason, "fallback");
    let c = decide(&s, 0);
    assert_eq!(c.reason, "pregame");
    assert_eq!(c.program.unwrap()["title"], "Kickoff");
    assert_eq!(project(&s, &c, 0)[0]["join"], 15 * M);
    assert_eq!(decide(&s, 15 * M).network, "CBS");
    s["held"] = s["listings"][0].clone();
    assert_eq!(decide(&s, 15 * M).network, "FOX");
    s["held"] = Value::Null;
    s["listings"][1]["start"] = json!(16 * M);
    assert_eq!(decide(&s, 0).network, "FOX");
    assert_eq!(decide(&s, 15 * M + 1).network, "FOX");
}
