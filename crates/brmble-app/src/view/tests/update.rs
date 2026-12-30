//! What the window does with a new version.

use brmble_update::releases::PAGE;

use super::*;
use crate::model::Looks;
use crate::notice::{Can, News};

fn says(bench: &mut Bench, news: News) {
    bench.model.other_notices = vec![Notice::Update(news)];
    bench.publish();
}

fn there(can: Can) -> News {
    let (new, ours) = ("0.2.0".into(), "0.1.0".into());
    News::There { new, ours, can }
}

#[gpui::test]
fn every_button_about_a_new_version_does_what_it_says(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Connect, cx);
    let (act, other) = ("notice-update-act", "notice-update-other");
    let failed = News::Failed {
        reason: "the disk is full".into(),
        ours: "0.1.0".into(),
    };
    let ready = News::Ready {
        new: "0.2.0".into(),
    };
    let cases = [
        (there(Can::Now), act, "Update", Intent::Update),
        (News::OtherCopy, act, "Try again", Intent::Update),
        (failed.clone(), act, "Try again", Intent::Update),
        (ready.clone(), act, "Restart", Intent::Restart),
    ];
    for (news, id, name, intent) in cases {
        says(&mut bench, news);
        assert_eq!(bench.says(id), name);
        bench.click(id);
        assert_eq!(bench.intents(), [intent]);
    }
    for news in [there(Can::Now), there(Can::Never), ready, News::OtherCopy] {
        says(&mut bench, news.clone());
        assert_eq!(bench.says(other), "Later");
        bench.click(other);
        assert_eq!(bench.intents(), [Intent::Close(Notice::Update(news))]);
    }
    for (news, id) in [(there(Can::Never), act), (failed, other)] {
        says(&mut bench, news);
        assert_eq!(bench.says(id), "Open the page");
        // The test platform only knows the last one.
        bench.cx.update(|_, cx| cx.open_url("nothing"));
        bench.click(id);
        assert_eq!(bench.cx.opened_url().as_deref(), Some(PAGE));
        assert_eq!(bench.intents(), []);
    }
}

/// The power failed after the exchange, so nobody waits for the first picture of this version. If it never
/// comes, `old.exe` is all that the user has. GPUI's test platform draws, but it never says that a picture is
/// on the screen, so this is a version that shows nothing.
#[gpui::test]
fn the_way_back_stays_until_the_window_shows_something(cx: &mut TestAppContext) {
    for ends in ["hidden", "closed"] {
        let folder = std::env::temp_dir().join(format!("brmble-shown-{}", std::process::id()));
        let old = folder.join("Brmble update/old.exe");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "old").unwrap();
        let program = folder.join("Brmble.exe");
        cx.update(prepare);
        let (front, _worker, changes) = link(Scene::Connect.model(), cx.executor().now());
        let (_, cx) = cx.add_window_view(|window, cx| {
            let shown = move || assert!(brmble_update::swap::tidy(&program));
            when_shown(shown, window, cx);
            View::new(front, changes, window, cx)
        });
        cx.executor().advance_clock(HIDDEN * 20);
        cx.run_until_parked();
        assert!(old.exists(), "removed before the first picture");
        if ends == "hidden" {
            cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        } else {
            cx.update(|window, _| window.remove_window());
        }
        cx.executor().advance_clock(HIDDEN * 2);
        cx.run_until_parked();
        assert_eq!(old.exists(), ends == "closed");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

/// During a call it is only said.
#[gpui::test]
fn in_a_call_there_is_nothing_to_click(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    says(&mut bench, there(Can::AfterTheCall));
    let text = "Brmble 0.2.0 is there. You can update after you leave";
    assert_eq!(bench.says("notice-update"), text);
    let nodes = bench.nodes();
    assert!(!nodes.iter().any(|(id, _)| id == "notice-update-act"));
}

#[gpui::test]
fn the_window_closes_for_the_new_version(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::UpdateReady, cx);
    bench.click("notice-update-act");
    bench.publish();
    assert_eq!(bench.cx.windows().len(), 1, "the worker decides");
    bench.model.restarts = true;
    let now = bench.cx.executor().now();
    bench.worker.publish(&bench.model, bench.handled, now);
    bench.cx.run_until_parked();
    assert_eq!(bench.cx.windows().len(), 0);
}

#[gpui::test]
fn the_settings_say_what_a_question_to_github_means(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    bench.resize(1280., 1800.);
    bench.click("open-settings");
    bench.intents();
    let last = |bench: &mut Bench, on, answered| {
        bench.model.settings.updates = Some(Looks { on, answered });
        bench.publish();
        bench.says("settings-updates-note")
    };
    for (answered, text) in [
        (None, "It has no answer yet."),
        (Some(0), "The last answer came just now."),
        (Some(1), "The last answer came 1 minute ago."),
        (Some(59), "The last answer came 59 minutes ago."),
        (Some(119), "The last answer came 1 hour ago."),
        (Some(180), "The last answer came 3 hours ago."),
    ] {
        let note = last(&mut bench, true, answered);
        assert!(note.contains("network address"), "{note}");
        assert!(note.ends_with(text), "{note}");
    }
    bench.click("settings-updates-not");
    assert_eq!(bench.intents(), [Intent::LookForUpdates(false)]);
    let note = last(&mut bench, false, Some(1));
    assert!(!note.contains("last answer"), "{note}");
    assert_eq!(bench.node("settings-updates-not")["toggled"], "True");
    bench.click("settings-updates-look");
    assert_eq!(bench.intents(), [Intent::LookForUpdates(true)]);

    // A build that never asks has no such choice.
    bench.model.settings.updates = None;
    bench.publish();
    assert!(!bench.nodes().iter().any(|(id, _)| id == "settings-updates"));
}

/// Whoever closes the window, or lets it close for the new version, still gets all that comes after it.
#[gpui::test]
fn only_a_session_that_ends_does_not_wait_for_the_window(cx: &mut TestAppContext) {
    for closed_before in [false, true] {
        let ended = Rc::new(std::cell::Cell::new(false));
        cx.update(|cx| {
            let ended = ended.clone();
            before_the_end(move || ended.set(true), cx);
        });
        let bench = Bench::new(Scene::UpdateReady, cx);
        if closed_before {
            bench.cx.update(|window, _| window.remove_window());
        }
        assert_eq!(bench.cx.windows().is_empty(), closed_before);
        // What GPUI does at WM_ENDSESSION, and also after the last window.
        cx.update(|cx| cx.shutdown());
        assert_eq!(ended.get(), !closed_before);
    }
}
