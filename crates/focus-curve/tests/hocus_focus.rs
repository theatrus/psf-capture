// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The same answers as Hocus Focus's own code.
//!
//! `hocus-focus.json` has 25 curves and what the plugin's classes returned
//! for them: every model, the hybrid's choice, its outliers and its
//! stability. The first is the plugin's saved report from a real run, the
//! others are made up: near and far from focus, leaning, noisy, with an
//! outlier, with too few points, and one that never turns.

use focus_curve::{Fit, Model, Point, Rules, best_focus, choose, fit, leave_one_out, regularize};
use serde_json::Value;

fn curves() -> Vec<Value> {
    serde_json::from_str(include_str!("hocus-focus.json")).unwrap()
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn points(curve: &Value) -> Vec<Point> {
    let list = curve["points"].as_array().unwrap();
    list.iter()
        .map(|p| Point {
            position: p[0].as_f64().unwrap(),
            hfr: p[1].as_f64().unwrap(),
            spread: p[2].as_f64().unwrap(),
        })
        .collect()
}

fn named(name: &str) -> Model {
    match name {
        "Symmetric" => Model::Symmetric,
        "UnevenBlend" => Model::UnevenBlend,
        "TiltedHyperbola" => Model::Tilted,
        "SmoothBlend" => Model::SmoothBlend,
        other => panic!("{other}"),
    }
}

/// Compares a fit with the plugin's.
///
/// Best focus agrees to a thousandth of a step, or two. What is left over
/// need not: points that are nearly perfect are still being reweighted when
/// both stop, after ten rounds.
fn compare(name: &str, ours: &Fit, theirs: &Value, step: f64) {
    let theirs = |key: &str| number(&theirs[key]);
    let x = theirs("x").unwrap();
    assert!(
        (ours.position - x).abs() < 0.002 * step,
        "{name}: {} is not {x}",
        ours.position
    );
    let near = |ours: f64, theirs: f64, slack: f64| (ours - theirs).abs() < slack;
    assert!(
        near(ours.hfr, theirs("y").unwrap(), 0.001),
        "{name}: {ours:?}"
    );
    assert!(
        near(ours.r_squared, theirs("r2").unwrap(), 1e-4),
        "{name}: {ours:?}"
    );
    let chi = theirs("chi2").unwrap();
    assert!(
        near(ours.chi_squared, chi, 0.01 * chi + 0.002),
        "{name}: {} is not {chi}",
        ours.chi_squared
    );
    if let (Some(error), Some(theirs)) = (ours.position_error, theirs("se")) {
        // it grows with what is left over, which need not agree
        let theirs = theirs * (ours.chi_squared / chi).sqrt();
        assert!(
            near(error, theirs, 0.01 * theirs + 0.002 * step),
            "{name}: ± {error} is not ± {theirs}"
        );
    }
}

#[test]
fn every_model_gives_the_plugins_fit() {
    for curve in curves() {
        let name = curve["name"].as_str().unwrap();
        let step = curve["step"].as_f64().unwrap();
        let points = regularize(&points(&curve));
        for (model, theirs) in curve["models"].as_object().unwrap() {
            let ours = fit(named(model), &points, step).unwrap();
            if points.len() < 5 && ours.model != Model::Symmetric {
                // five numbers through four points: many curves are exact
                assert!(ours.chi_squared < 1e-9, "{name}: {ours:?}");
                continue;
            }
            compare(&format!("{name}, {model}"), &ours, theirs, step);
        }
    }
}

#[test]
fn the_choice_is_the_plugins() {
    for curve in curves() {
        let name = curve["name"].as_str().unwrap();
        let step = curve["step"].as_f64().unwrap();
        let points = regularize(&points(&curve));
        let rules = Rules {
            step,
            max_outliers: curve["max_outliers"].as_u64().unwrap() as usize,
            confidence: curve["confidence"].as_f64().unwrap(),
        };
        let choice = choose(&points, &rules).unwrap();
        let theirs = named(curve["chosen"].as_str().unwrap());
        assert_eq!(choice.fit.model, theirs, "{name}");
        compare(name, &choice.fit, &curve["best"], step);
        let outliers: Vec<f64> = choice.outliers.iter().map(|p| p.position).collect();
        let rejected = curve["rejected"].as_array().unwrap();
        let rejected: Vec<f64> = rejected.iter().filter_map(number).collect();
        assert_eq!(outliers, rejected, "{name}");

        let ours = leave_one_out(theirs, &points, step);
        let theirs = number(&curve["stability"]);
        assert_eq!(ours.is_some(), theirs.is_some(), "{name}");
        if let (Some(ours), Some(theirs)) = (ours, theirs) {
            let slack = 0.01 * theirs + 0.002 * step;
            assert!(
                (ours - theirs).abs() < slack,
                "{name}: {ours}, not {theirs}"
            );
        }
    }
}

#[test]
fn the_real_report_comes_out_the_same() {
    let curve = &curves()[0];
    let found = best_focus(&points(curve), 4, &Rules::new(479.0)).unwrap();
    // from the report itself
    assert_eq!(found.fit.model, Model::Symmetric);
    assert!((found.fit.position - 24980.376).abs() < 0.01, "{found:?}");
    assert!((found.fit.hfr - 1.904_786).abs() < 1e-4);
    assert!((found.fit.position_error.unwrap() - 0.700_941).abs() < 1e-3);
    assert!((found.fit.reduced_chi_squared - 0.000_172_856).abs() < 1e-7);
    assert!((found.stability.unwrap() - 0.566_187).abs() < 0.01);
    assert!(found.outliers.is_empty() && found.far.is_empty());
}

#[test]
fn points_far_from_focus_are_left_out() {
    let hfr = |x: f64| 2.0 * (1.0 + ((x - 5000.0) / 150.0).powi(2)).sqrt();
    let mut points: Vec<Point> = (0..18)
        .map(|i| 3700.0 + 100.0 * f64::from(i))
        .map(|position| Point {
            position,
            // seeing and noise make far stars read small
            hfr: hfr(position).min(9.0),
            spread: 0.2,
        })
        .collect();
    points.reverse();
    let found = best_focus(&points, 4, &Rules::new(100.0)).unwrap();
    assert!((found.fit.position - 5000.0).abs() < 2.0, "{found:?}");
    assert!(
        found
            .far
            .iter()
            .all(|p| (p.position - 5000.0).abs() >= 450.0)
    );
    assert_eq!(found.far.len() + 9, points.len());
}

#[test]
fn nothing_comes_of_nothing() {
    let rules = Rules::new(100.0);
    assert!(best_focus(&[], 4, &rules).is_none());
    let flat = |hfr: f64| -> Vec<Point> {
        let at = |i| Point {
            position: 100.0 * f64::from(i),
            hfr,
            spread: 0.0,
        };
        (0..9).map(at).collect()
    };
    assert!(best_focus(&flat(0.0), 4, &rules).is_none());
    assert!(best_focus(&flat(3.0), 4, &rules).is_none());
}
