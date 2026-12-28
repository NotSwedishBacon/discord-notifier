use std::fmt::Write as _;
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use chrono::{NaiveDate, Timelike};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{self, fontdb};

use crate::prices::PricePoint;

pub const CHART_WIDTH: u32 = 1800;
pub const CHART_HEIGHT: u32 = 975;

const PLOT_LEFT: f64 = 145.0;
const PLOT_RIGHT: f64 = 1755.0;
const PLOT_TOP: f64 = 105.0;
const PLOT_BOTTOM: f64 = 865.0;
const PLOT_WIDTH: f64 = PLOT_RIGHT - PLOT_LEFT;
const PLOT_HEIGHT: f64 = PLOT_BOTTOM - PLOT_TOP;

const BG_COLOR: &str = "#202225";
const SHADE_COLOR: &str = "#2a2d31";
const CHEAP_COLOR: &str = "#43a047";
const EXPENSIVE_COLOR: &str = "#e53935";
const BAR_EDGE_COLOR: &str = "#151619";
const GRID_COLOR: &str = "#4b4d52";
const ZERO_LINE_COLOR: &str = "#72767d";
const LABEL_COLOR: &str = "#d7d9dc";
const TITLE_COLOR: &str = "#ffffff";

/// Render the dark-themed daily electricity price bar chart as PNG bytes.
pub fn create_chart_png(price_points: &[PricePoint], date: NaiveDate) -> Result<Vec<u8>> {
    let svg = build_chart_svg(price_points, date)?;
    render_svg_to_png(&svg)
}

/// Build the SVG markup for the electricity price chart (1800x975).
pub fn build_chart_svg(price_points: &[PricePoint], date: NaiveDate) -> Result<String> {
    if price_points.is_empty() {
        bail!("Cannot create chart for an empty set of price points");
    }

    let mut points = price_points.to_vec();
    points.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then_with(|| a.sek_per_kwh.total_cmp(&b.sek_per_kwh))
    });

    let count = points.len();
    let minimum = points
        .iter()
        .map(|p| p.sek_per_kwh)
        .fold(f64::INFINITY, f64::min);
    let maximum = points
        .iter()
        .map(|p| p.sek_per_kwh)
        .fold(f64::NEG_INFINITY, f64::max);
    let average = points.iter().map(|p| p.sek_per_kwh).sum::<f64>() / (count as f64);

    let y_max = (maximum * 1.18).max(1.0);
    let y_min = if minimum < 0.0 { minimum * 1.18 } else { 0.0 };
    let y_span = (y_max - y_min).max(1e-6);

    let y_to_px = |value: f64| -> f64 { PLOT_BOTTOM - ((value - y_min) / y_span) * PLOT_HEIGHT };
    let zero_y = y_to_px(0.0);

    let slot_width = PLOT_WIDTH / (count as f64);
    let bar_width = slot_width * 0.9;
    let bar_inset = (slot_width - bar_width) / 2.0;

    let (ticks, decimals) = compute_y_ticks(y_min, y_max);

    let mut svg = String::with_capacity(16 * 1024);
    let _ = writeln!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{CHART_WIDTH}" height="{CHART_HEIGHT}" viewBox="0 0 {CHART_WIDTH} {CHART_HEIGHT}">"##
    );

    // Background
    let _ = writeln!(
        svg,
        r##"  <rect x="0" y="0" width="{CHART_WIDTH}" height="{CHART_HEIGHT}" fill="{BG_COLOR}"/>"##
    );

    // Alternating shaded hour bands (4 intervals shaded, 4 unshaded — matching matplotlib axvspan)
    let band_step = if count >= 48 { 8 } else { 2 };
    let band_width_slots = band_step / 2;
    let mut start_idx = 0usize;
    while start_idx < count {
        let end_idx = (start_idx + band_width_slots).min(count);
        let x = PLOT_LEFT + (start_idx as f64) * slot_width;
        let w = ((end_idx - start_idx) as f64) * slot_width;
        let _ = writeln!(
            svg,
            r##"  <rect x="{x:.2}" y="{PLOT_TOP:.2}" width="{w:.2}" height="{PLOT_HEIGHT:.2}" fill="{SHADE_COLOR}"/>"##
        );
        start_idx += band_step;
    }

    // Horizontal grid lines and Y-axis tick labels
    for tick in &ticks {
        let y = y_to_px(*tick);
        let _ = writeln!(
            svg,
            r##"  <line x1="{PLOT_LEFT:.2}" y1="{y:.2}" x2="{PLOT_RIGHT:.2}" y2="{y:.2}" stroke="{GRID_COLOR}" stroke-opacity="0.45" stroke-width="1.2"/>"##
        );
        let display_val = if tick.abs() < 1e-9 { 0.0 } else { *tick };
        let label = format!("{display_val:.decimals$}");
        let label_x = PLOT_LEFT - 14.0;
        let label_y = y + 6.0;
        let _ = writeln!(
            svg,
            r##"  <text x="{label_x:.2}" y="{label_y:.2}" fill="{LABEL_COLOR}" font-family="DejaVu Sans" font-size="18" text-anchor="end">{label}</text>"##
        );
    }

    // Price bars
    for (idx, point) in points.iter().enumerate() {
        let color = if point.sek_per_kwh < average {
            CHEAP_COLOR
        } else {
            EXPENSIVE_COLOR
        };
        let x = PLOT_LEFT + (idx as f64) * slot_width + bar_inset;
        let value_y = y_to_px(point.sek_per_kwh);
        let (rect_y, rect_h) = if point.sek_per_kwh >= 0.0 {
            (value_y, (zero_y - value_y).max(0.0))
        } else {
            (zero_y, (value_y - zero_y).max(0.0))
        };
        let _ = writeln!(
            svg,
            r##"  <rect x="{x:.2}" y="{rect_y:.2}" width="{bar_width:.2}" height="{rect_h:.2}" fill="{color}" stroke="{BAR_EDGE_COLOR}" stroke-width="0.9"/>"##
        );
    }

    // Emphasized zero baseline if negative prices exist
    if y_min < 0.0 {
        let _ = writeln!(
            svg,
            r##"  <line x1="{PLOT_LEFT:.2}" y1="{zero_y:.2}" x2="{PLOT_RIGHT:.2}" y2="{zero_y:.2}" stroke="{ZERO_LINE_COLOR}" stroke-opacity="0.75" stroke-width="1.4"/>"##
        );
    }

    // X-axis hourly tick labels (`| HH`, aligned to the start of each hour)
    let tick_y = PLOT_BOTTOM + 28.0;
    for (idx, point) in points.iter().enumerate() {
        if point.start.minute() == 0 {
            let x = PLOT_LEFT + (idx as f64) * slot_width;
            let hour = point.start.hour();
            let _ = writeln!(
                svg,
                r##"  <text x="{x:.2}" y="{tick_y:.2}" fill="{LABEL_COLOR}" font-family="DejaVu Sans" font-size="18" text-anchor="start">| {hour:02}</text>"##
            );
        }
    }

    // Chart title
    let center_x = (PLOT_LEFT + PLOT_RIGHT) / 2.0;
    let title_y = 66.0;
    let formatted_date = date.format("%Y-%m-%d");
    let _ = writeln!(
        svg,
        r##"  <text x="{center_x:.2}" y="{title_y:.2}" fill="{TITLE_COLOR}" font-family="DejaVu Sans" font-size="33" font-weight="bold" text-anchor="middle">DAGLIGA ELPRISER {formatted_date}</text>"##
    );

    // X-axis label
    let x_label_y = 942.0;
    let _ = writeln!(
        svg,
        r##"  <text x="{center_x:.2}" y="{x_label_y:.2}" fill="{LABEL_COLOR}" font-family="DejaVu Sans" font-size="21" font-weight="bold" text-anchor="middle">TID</text>"##
    );

    // Y-axis label (rotated 90 degrees counter-clockwise)
    let y_label_x = 46.0;
    let y_label_y = (PLOT_TOP + PLOT_BOTTOM) / 2.0;
    let _ = writeln!(
        svg,
        r##"  <text x="{y_label_x:.2}" y="{y_label_y:.2}" fill="{LABEL_COLOR}" font-family="DejaVu Sans" font-size="21" font-weight="bold" text-anchor="middle" transform="rotate(-90 {y_label_x:.2} {y_label_y:.2})">SPOTPRIS (SEK/KWH)</text>"##
    );

    svg.push_str("</svg>\n");
    Ok(svg)
}

fn compute_y_ticks(y_min: f64, y_max: f64) -> (Vec<f64>, usize) {
    let span = (y_max - y_min).max(1e-6);
    let rough_step = span / 6.0;
    let pow10 = 10_f64.powf(rough_step.log10().floor());

    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|&m| m * pow10)
        .find(|&candidate| candidate >= rough_step)
        .unwrap_or(10.0 * pow10);

    let first_tick = (y_min / step).ceil() as i64;
    let last_tick = (y_max / step).floor() as i64;

    let mut ticks = Vec::new();
    for i in first_tick..=last_tick {
        let value = (i as f64) * step;
        if value >= y_min - 1e-9 && value <= y_max + 1e-9 {
            ticks.push(value);
        }
    }
    if ticks.is_empty() {
        ticks.push(0.0);
        ticks.push(y_max);
    }

    let decimals = if (step * 10.0 - (step * 10.0).round()).abs() < 1e-6 {
        1
    } else if (step * 100.0 - (step * 100.0).round()).abs() < 1e-6 {
        2
    } else {
        3
    };

    (ticks, decimals)
}

fn font_resolver() -> &'static usvg::FontdbResolver {
    static RESOLVER: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    RESOLVER.get_or_init(|| {
        usvg::FontdbResolver::new(|| {
            let mut db = fontdb::Database::new();
            db.load_font_data(dejavu::sans::regular().to_vec());
            db.load_font_data(dejavu::sans::bold().to_vec());
            db
        })
    })
}

fn render_svg_to_png(svg: &str) -> Result<Vec<u8>> {
    let options = usvg::Options {
        font_family: "DejaVu Sans".to_string(),
        ..usvg::Options::default()
    };
    let resolvers = usvg::Resolvers {
        font: font_resolver(),
        ..usvg::Resolvers::default()
    };

    let tree = usvg::Tree::from_str(svg, &options, &resolvers)
        .context("Failed to parse generated chart SVG")?;

    let mut pixmap =
        Pixmap::new(CHART_WIDTH, CHART_HEIGHT).context("Failed to allocate chart pixmap")?;
    resvg::render(&tree, Transform::identity(), &mut pixmap.as_mut());

    pixmap
        .encode_png()
        .context("Failed to encode rendered chart as PNG")
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Duration};

    use super::*;

    fn sample_points() -> Vec<PricePoint> {
        let start = DateTime::parse_from_rfc3339("2026-12-28T00:00:00+01:00").unwrap();
        (0..96)
            .map(|i| {
                let hour = (i / 4) as f64;
                let price =
                    0.25 + 0.9 * ((hour - 4.0) * std::f64::consts::PI / 18.0).sin().max(0.0);
                PricePoint {
                    start: start + Duration::minutes(15 * i as i64),
                    sek_per_kwh: price,
                }
            })
            .collect()
    }

    #[test]
    fn builds_svg_with_expected_title_and_hour_labels() {
        let points = sample_points();
        let date = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let svg = build_chart_svg(&points, date).unwrap();

        assert!(svg.contains("DAGLIGA ELPRISER 2026-12-28"));
        assert!(svg.contains("SPOTPRIS (SEK/KWH)"));
        assert!(svg.contains(">TID<"));
        assert!(svg.contains(">| 00<"));
        assert!(svg.contains(">| 23<"));
        assert!(svg.contains(CHEAP_COLOR));
        assert!(svg.contains(EXPENSIVE_COLOR));
    }

    #[test]
    fn renders_valid_1800x975_png() {
        let points = sample_points();
        let date = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let png = create_chart_png(&points, date).unwrap();

        // PNG magic signature
        assert!(png.len() > 1000);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

        // IHDR width and height (big-endian u32 at bytes 16..24)
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert_eq!(width, CHART_WIDTH);
        assert_eq!(height, CHART_HEIGHT);
    }
}
