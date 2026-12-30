//! Offline, single-pier commissioning check. No link, rig or command
//! interface is available here. Recompute from the observations, ignoring
//! cached summary numbers and any prior review in the exported survey.
use super::fit;
use capture_astro::{apparent, separation_arcsec};
use capture_types::{
    PierSide, PointingSurvey, PositionState, SurveyCandidate, SurveyPoint, SurveyPrediction,
    SurveyReview, SurveySample, SurveyStage,
};

struct Row {
    field: u8,
    dec: f64,
    sample: SurveySample,
}

fn place(ra: f64, dec: f64) -> bool {
    (0.0..24.).contains(&ra) && (-90.0..=90.).contains(&dec)
}

fn observation(
    p: &SurveyPoint,
    field: u8,
    side: PierSide,
    start: u64,
    end: u64,
) -> Result<Row, &'static str> {
    let path = p.path.as_ref().ok_or("Missing route")?;
    let s = p.sample.as_ref().ok_or("Missing solve")?;
    let r = s.reference.as_ref().ok_or("Missing mount reading")?;
    if p.blocked.is_some()
        || p.problem.is_some()
        || path.samples < 2
        || !place(path.from_ra_hours, path.from_dec_degrees)
        || !(15.0..=88.).contains(&path.lowest_deg)
        || !(path.lowest_deg..=88.).contains(&path.highest_deg)
        || !(start..=r.started_ms).contains(&path.checked_ms)
    {
        return Err("Check clearance");
    }
    if !(0.1..=30.).contains(&r.exposure_seconds)
        || !(r.started_ms..=end).contains(&s.midpoint_ms)
        || r.started_ms
            .saturating_add((r.exposure_seconds * 500.).round() as u64)
            != s.midpoint_ms
        || r.observed_ms > r.started_ms
        || r.started_ms - r.observed_ms > 5000
        || r.observed_ms < path.checked_ms.saturating_sub(1000)
    {
        return Err("Check time");
    }
    if r.pier_side != Some(side) || r.position == PositionState::Unknown {
        return Err("Check pier side and position");
    }
    let q = &s.solution;
    if !place(r.mount_ra_hours, r.mount_dec_degrees)
        || !place(p.ra_hours, p.dec_degrees)
        || !place(q.ra_hours, q.dec_degrees)
        || !place(r.apparent_ra_hours, r.apparent_dec_degrees)
        || !(-12.0..12.).contains(&s.hour_angle)
        || !(0.0..24.).contains(&r.sidereal_hours)
        || q.matched_stars < 8
        || !(0.0..=q.scale_arcsec * 2.).contains(&q.rms_arcsec)
        || q.scale_arcsec <= 0.
        || !q.scale_arcsec.is_finite()
        || !q.rotation_degrees.is_finite()
    {
        return Err("Check coordinates and plate solve");
    }
    let separation = |a: f64, b: f64, c: f64, d: f64| separation_arcsec((a * 15., b), (c * 15., d));
    if separation(
        r.mount_ra_hours,
        r.mount_dec_degrees,
        p.ra_hours,
        p.dec_degrees,
    ) > 120.
    {
        return Err("Mount missed target");
    }
    let (ra, dec) = apparent((q.ra_hours * 15., q.dec_degrees), s.midpoint_ms);
    let ha = (r.sidereal_hours - r.mount_ra_hours + 12.).rem_euclid(24.) - 12.;
    if separation(ra, dec, r.apparent_ra_hours, r.apparent_dec_degrees) > 0.01
        || ((r.sidereal_hours - p.ra_hours - s.hour_angle + 12.).rem_euclid(24.) - 12.).abs() > 1e-6
        || (side == PierSide::East) != (ha > 0.)
        || ha.abs() < 0.35
    {
        return Err("Check coordinates and sidereal time");
    }
    let sample = fit::sample(
        (r.mount_ra_hours, r.mount_dec_degrees),
        s.sequence,
        s.midpoint_ms,
        ha,
        q.clone(),
    );
    if !sample.separation_arcsec.is_finite() || sample.separation_arcsec > 3600. {
        return Err("Check pointing");
    }
    Ok(Row {
        field,
        dec: r.mount_dec_degrees,
        sample,
    })
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    (values[(n - 1) / 2] + values[n / 2]) * 0.5
}

fn span(values: impl Iterator<Item = f64> + Clone) -> f64 {
    values.clone().fold(f64::NEG_INFINITY, f64::max) - values.fold(f64::INFINITY, f64::min)
}

fn validate(rows: &[Row]) -> Option<SurveyCandidate> {
    let all: Vec<_> = rows.iter().map(|r| (r.dec, &r.sample)).collect();
    let (fit, terms_arcsec) = fit::solve(&all)?;
    let mut predictions = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let mut train = all.clone();
        train.remove(i);
        let (_, terms) = fit::solve(&train)?;
        predictions.push(SurveyPrediction {
            field: row.field,
            error_arcsec: row.sample.separation_arcsec,
            residual_arcsec: fit::residual(terms, row.dec, &row.sample),
            outlier: false,
        });
    }
    let center = median(predictions.iter().map(|p| p.residual_arcsec).collect());
    let mad = median(
        predictions
            .iter()
            .map(|p| (p.residual_arcsec - center).abs())
            .collect(),
    );
    // Review threshold only. Keep every field in the actual fit unless
    // the operator explicitly asks for a new fit excluding that field.
    let threshold_arcsec = center + (6. * mad).max(1.);
    for p in &mut predictions {
        p.outlier = p.residual_arcsec > threshold_arcsec;
    }
    let rms = |value: fn(&SurveyPrediction) -> f64| {
        (predictions.iter().map(|p| value(p).powi(2)).sum::<f64>() / rows.len() as f64).sqrt()
    };
    Some(SurveyCandidate {
        raw_rms_arcsec: rms(|p| p.error_arcsec),
        test_rms_arcsec: rms(|p| p.residual_arcsec),
        fit,
        terms_arcsec,
        ha_span_hours: span(rows.iter().map(|r| r.sample.hour_angle)),
        dec_span_degrees: span(rows.iter().map(|r| r.dec)),
        threshold_arcsec,
        predictions,
    })
}

/// Refit a completed survey. Exclusions are one-based field numbers.
/// The original survey and its measured statistics remain unchanged.
pub fn check_model(survey: &PointingSurvey, exclude: &[u8]) -> SurveyReview {
    let mut review = SurveyReview {
        used: vec![],
        excluded: vec![],
        issues: vec![],
        candidate: None,
    };
    let (Some(start), Some(end), Some(side), Some(_)) = (
        survey.started_at_ms,
        survey.ended_at_ms,
        survey.pier_side,
        survey.equipment.as_ref(),
    ) else {
        review
            .issues
            .push("Need a timed survey with equipment and pier side".into());
        return review;
    };
    if !matches!(survey.stage, SurveyStage::Done {})
        || survey.points.len() != 12
        || survey.id.is_empty()
        || !(946_684_800_000..=4_102_444_800_000).contains(&start)
        || !(start..=start + 1_800_000).contains(&end)
    {
        review
            .issues
            .push("Check the completed survey and its times".into());
        return review;
    }
    for field in exclude {
        if !(1..=12).contains(field)
            || review.excluded.contains(field)
            || survey.points[usize::from(*field) - 1].sample.is_none()
        {
            review.issues.push(format!("Invalid exclusion #{field}"));
        } else {
            review.excluded.push(*field);
        }
    }
    let mut rows = Vec::<Row>::new();
    for (i, p) in survey.points.iter().enumerate() {
        let field = (i + 1) as u8;
        if review.excluded.contains(&field)
            || (p.sample.is_none() && (p.blocked.is_some() || p.problem.is_some()))
        {
            continue;
        }
        match observation(p, field, side, start, end) {
            Ok(row) => {
                if let Some(prev) = rows.last()
                    && (row.sample.sequence <= prev.sample.sequence
                        || row.sample.midpoint_ms <= prev.sample.midpoint_ms)
                {
                    review.issues.push(format!("#{field} · Check frame order"));
                }
                review.used.push(field);
                rows.push(row);
            }
            Err(why) => review.issues.push(format!("#{field} · {why}")),
        }
    }
    if rows.len() < 7 {
        review.issues.push("Need seven usable fields".into());
    }
    if review.issues.is_empty() {
        review.candidate = validate(&rows);
        if let Some(c) = &review.candidate {
            if c.predictions.iter().any(|p| p.outlier) {
                review.issues.push("Review outliers".into());
            }
            if c.test_rms_arcsec >= c.raw_rms_arcsec {
                review
                    .issues
                    .push("Prediction did not improve pointing".into());
            }
        } else {
            review.issues.push("Need wider coverage".into());
        }
    }
    review
}
