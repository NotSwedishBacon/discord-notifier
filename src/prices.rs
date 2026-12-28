use anyhow::{Result, bail};
use chrono::{DateTime, Duration, FixedOffset, Timelike};

/// A single timestamped electricity price interval.
#[derive(Debug, Clone, PartialEq)]
pub struct PricePoint {
    pub start: DateTime<FixedOffset>,
    pub sek_per_kwh: f64,
}

/// A contiguous daytime window highlighted as cheapest or most expensive.
#[derive(Debug, Clone, PartialEq)]
pub struct PriceWindow {
    pub start: DateTime<FixedOffset>,
    pub end: DateTime<FixedOffset>,
    pub average_sek_per_kwh: f64,
}

/// Summary statistics, ranked windows, and sorted price points for a day.
#[derive(Debug, Clone)]
pub struct PriceSummary {
    pub markdown: String,
    pub min: f64,
    pub max: f64,
    pub average: f64,
    pub cheapest_window: PriceWindow,
    pub most_expensive_window: PriceWindow,
    pub points: Vec<PricePoint>,
}

/// Sort price points, compute daily statistics and recommended windows, and render Discord markdown.
pub fn analyze_prices(mut points: Vec<PricePoint>) -> Result<PriceSummary> {
    if points.is_empty() {
        bail!("Cannot summarize an empty list of price points");
    }

    for point in &points {
        if !point.sek_per_kwh.is_finite() {
            bail!("Price points contain a non-finite SEK/kWh value");
        }
    }

    points.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then_with(|| a.sek_per_kwh.total_cmp(&b.sek_per_kwh))
    });

    let min = points
        .iter()
        .map(|p| p.sek_per_kwh)
        .fold(f64::INFINITY, f64::min);
    let max = points
        .iter()
        .map(|p| p.sek_per_kwh)
        .fold(f64::NEG_INFINITY, f64::max);
    let average = mean(points.iter().map(|p| p.sek_per_kwh));

    let interval = infer_interval(&points);
    let cheapest_window = find_ranked_window(&points, average, interval, true);
    let most_expensive_window = find_ranked_window(&points, average, interval, false);

    let markdown = format!(
        "**Prisöversikt**\n\
         Min: {:.2} SEK/kWh\n\
         Max: {:.2} SEK/kWh\n\
         Snitt: {:.2} SEK/kWh\n\n\
         **Billigast**\n\
         {}-{} ({:.2} SEK/kWh i snitt)\n\n\
         **Dyrast**\n\
         {}-{} ({:.2} SEK/kWh i snitt)",
        min,
        max,
        average,
        cheapest_window.start.format("%H:%M"),
        cheapest_window.end.format("%H:%M"),
        cheapest_window.average_sek_per_kwh,
        most_expensive_window.start.format("%H:%M"),
        most_expensive_window.end.format("%H:%M"),
        most_expensive_window.average_sek_per_kwh,
    );

    Ok(PriceSummary {
        markdown,
        min,
        max,
        average,
        cheapest_window,
        most_expensive_window,
        points,
    })
}

fn infer_interval(sorted_points: &[PricePoint]) -> Duration {
    sorted_points
        .windows(2)
        .map(|pair| pair[1].start.signed_duration_since(pair[0].start))
        .filter(|delta| *delta > Duration::zero())
        .min()
        .unwrap_or_else(|| Duration::minutes(15))
}

fn find_ranked_window(
    sorted_points: &[PricePoint],
    daily_average: f64,
    interval: Duration,
    cheapest: bool,
) -> PriceWindow {
    let daytime: Vec<&PricePoint> = sorted_points
        .iter()
        .filter(|point| point.start.hour() >= 6)
        .collect();
    let candidates = if daytime.is_empty() {
        sorted_points.iter().collect::<Vec<_>>()
    } else {
        daytime
    };

    if let Some(window) = select_best_window(&candidates, daily_average, interval, cheapest) {
        return window;
    }

    // Fallback when every daytime point sits on the same side of the 24h average
    // (for example, deeply negative night prices dragging the daily mean below all daytime prices).
    let daytime_average = mean(candidates.iter().map(|p| p.sek_per_kwh));
    if let Some(window) = select_best_window(&candidates, daytime_average, interval, cheapest) {
        return window;
    }

    // Final fallback if all candidate prices are identical: pick the extreme point.
    let extreme = if cheapest {
        candidates
            .iter()
            .min_by(|a, b| a.sek_per_kwh.total_cmp(&b.sek_per_kwh))
            .copied()
    } else {
        candidates
            .iter()
            .max_by(|a, b| a.sek_per_kwh.total_cmp(&b.sek_per_kwh))
            .copied()
    }
    .expect("candidates is non-empty");

    PriceWindow {
        start: extreme.start,
        end: extreme.start + interval,
        average_sek_per_kwh: extreme.sek_per_kwh,
    }
}

fn select_best_window(
    candidates: &[&PricePoint],
    threshold: f64,
    interval: Duration,
    cheapest: bool,
) -> Option<PriceWindow> {
    let mut windows: Vec<Vec<&PricePoint>> = Vec::new();
    let mut current: Vec<&PricePoint> = Vec::new();

    for &point in candidates {
        let is_cheap = point.sek_per_kwh < threshold;
        let is_match = if cheapest { is_cheap } else { !is_cheap };
        let is_contiguous = current
            .last()
            .is_some_and(|prev| point.start.signed_duration_since(prev.start) == interval);

        if is_match && (current.is_empty() || is_contiguous) {
            current.push(point);
        } else {
            if !current.is_empty() {
                windows.push(std::mem::take(&mut current));
            }
            if is_match {
                current.push(point);
            }
        }
    }
    if !current.is_empty() {
        windows.push(current);
    }

    let selected = windows.into_iter().max_by(|a, b| {
        window_score(a, threshold, cheapest).total_cmp(&window_score(b, threshold, cheapest))
    })?;

    let start = selected.first()?.start;
    let end = selected.last()?.start + interval;
    let avg = mean(selected.iter().map(|p| p.sek_per_kwh));

    Some(PriceWindow {
        start,
        end,
        average_sek_per_kwh: avg,
    })
}

fn window_score(window: &[&PricePoint], threshold: f64, cheapest: bool) -> f64 {
    let mut sum = 0.0;
    let mut max_distance = f64::NEG_INFINITY;
    for point in window {
        let distance = if cheapest {
            threshold - point.sek_per_kwh
        } else {
            point.sek_per_kwh - threshold
        };
        sum += distance;
        if distance > max_distance {
            max_distance = distance;
        }
    }
    sum + max_distance
}

fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for value in values {
        sum += value;
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        sum / (count as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_points(prices: &[f64]) -> Vec<PricePoint> {
        let start = DateTime::parse_from_rfc3339("2026-12-28T00:00:00+01:00").unwrap();
        prices
            .iter()
            .enumerate()
            .map(|(i, &price)| PricePoint {
                start: start + Duration::minutes(15 * i as i64),
                sek_per_kwh: price,
            })
            .collect()
    }

    #[test]
    fn analyzes_96_intervals_matching_original_algorithm() {
        // 96 fifteen-minute intervals (mean = 0.7375):
        // 00:00-06:00 (0..24): 0.50 (excluded from daytime recommendations)
        // 06:00-09:00 (24..36): 1.10 (above mean)
        // 09:00-15:00 (36..60): 0.20 (below mean — cheapest contiguous window)
        // 15:00-18:00 (60..72): 2.00 (above mean — most expensive contiguous window)
        // 18:00-21:00 (72..84): 0.40 (below mean — smaller cheap window)
        // 21:00-24:00 (84..96): 1.00 (above mean)
        let mut prices = Vec::with_capacity(96);
        for i in 0..96 {
            let p = match i {
                0..24 => 0.50,
                24..36 => 1.10,
                36..60 => 0.20,
                60..72 => 2.00,
                72..84 => 0.40,
                _ => 1.00,
            };
            prices.push(p);
        }

        let summary = analyze_prices(make_points(&prices)).unwrap();
        assert!((summary.min - 0.20).abs() < 1e-9);
        assert!((summary.max - 2.00).abs() < 1e-9);
        assert!((summary.average - 0.7375).abs() < 1e-9);
        assert_eq!(
            summary.cheapest_window.start.format("%H:%M").to_string(),
            "09:00"
        );
        assert_eq!(
            summary.cheapest_window.end.format("%H:%M").to_string(),
            "15:00"
        );
        assert!((summary.cheapest_window.average_sek_per_kwh - 0.20).abs() < 1e-9);
        assert_eq!(
            summary
                .most_expensive_window
                .start
                .format("%H:%M")
                .to_string(),
            "15:00"
        );
        assert_eq!(
            summary
                .most_expensive_window
                .end
                .format("%H:%M")
                .to_string(),
            "18:00"
        );
        assert!((summary.most_expensive_window.average_sek_per_kwh - 2.00).abs() < 1e-9);
        assert!(summary.markdown.contains("**Prisöversikt**"));
        assert!(
            summary
                .markdown
                .contains("09:00-15:00 (0.20 SEK/kWh i snitt)")
        );
        assert!(
            summary
                .markdown
                .contains("15:00-18:00 (2.00 SEK/kWh i snitt)")
        );
    }

    #[test]
    fn handles_flat_prices_without_panicking() {
        let prices = vec![0.75; 96];
        let summary = analyze_prices(make_points(&prices)).unwrap();
        assert!((summary.min - 0.75).abs() < 1e-9);
        assert!((summary.max - 0.75).abs() < 1e-9);
        assert!((summary.average - 0.75).abs() < 1e-9);
    }

    #[test]
    fn handles_deeply_negative_night_prices_without_panicking() {
        let mut prices = vec![-10.0; 24];
        prices.extend(vec![0.50; 36]);
        prices.extend(vec![1.50; 36]);
        let summary = analyze_prices(make_points(&prices)).unwrap();
        assert_eq!(
            summary.cheapest_window.start.format("%H:%M").to_string(),
            "06:00"
        );
        assert_eq!(
            summary.cheapest_window.end.format("%H:%M").to_string(),
            "15:00"
        );
    }
}
