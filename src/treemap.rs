use egui::Rect;

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct TreemapItem {
    pub index: usize,
    pub rect: Rect,
    pub size: u64,
    pub depth: usize,
}

pub fn layout_squarified(
    items: &[(usize, u64)], // (index, size)
    bounds: Rect,
    depth: usize,
) -> Vec<TreemapItem> {
    if items.is_empty() || bounds.width() < 1.0 || bounds.height() < 1.0 {
        return vec![];
    }

    let total: u64 = items.iter().map(|(_, s)| *s).sum();
    if total == 0 {
        return vec![];
    }

    let mut result = Vec::new();
    let mut remaining = items.to_vec();
    let mut current_bounds = bounds;

    while !remaining.is_empty() {
        let total_remaining: u64 = remaining.iter().map(|(_, s)| *s).sum();
        if total_remaining == 0 {
            break;
        }

        let w = current_bounds.width().min(current_bounds.height());
        let area = current_bounds.width() * current_bounds.height();

        let mut row: Vec<(usize, u64)> = vec![];
        let mut row_area = 0.0f64;
        let mut best_ratio = f64::MAX;

        for i in 0..remaining.len() {
            let (idx, size) = remaining[i];
            let item_area = (size as f64 / total_remaining as f64) * area as f64;

            let new_row_area = row_area + item_area;
            let ratio = worst_ratio(&row, item_area, new_row_area, w as f64, area as f64, total_remaining);

            if ratio <= best_ratio {
                row.push((idx, size));
                row_area = new_row_area;
                best_ratio = ratio;
            } else {
                break;
            }
        }

        if row.is_empty() {
            row.push(remaining[0]);
        }

        let row_len = row.len();
        let row_fraction = row_area / area as f64;
        let horizontal = current_bounds.width() >= current_bounds.height();

        let mut pos = if horizontal {
            current_bounds.min.y as f64
        } else {
            current_bounds.min.x as f64
        };

        let row_total: u64 = row.iter().map(|(_, s)| *s).sum();

        for (idx, size) in &row {
            let frac = if row_total > 0 {
                *size as f64 / row_total as f64
            } else {
                0.0
            };

            let span = if horizontal {
                current_bounds.height() as f64 * frac
            } else {
                current_bounds.width() as f64 * frac
            };

            let rect = if horizontal {
                Rect::from_min_max(
                    egui::pos2(
                        current_bounds.min.x,
                        pos as f32,
                    ),
                    egui::pos2(
                        current_bounds.min.x + (current_bounds.width() * row_fraction as f32),
                        (pos + span) as f32,
                    ),
                )
            } else {
                Rect::from_min_max(
                    egui::pos2(
                        pos as f32,
                        current_bounds.min.y,
                    ),
                    egui::pos2(
                        (pos + span) as f32,
                        current_bounds.min.y + (current_bounds.height() * row_fraction as f32),
                    ),
                )
            };

            result.push(TreemapItem {
                index: *idx,
                rect,
                size: *size,
                depth,
            });

            pos += span;
        }

        // Shrink bounds for remaining items
        if horizontal {
            let used = current_bounds.width() * row_fraction as f32;
            current_bounds = Rect::from_min_max(
                egui::pos2(current_bounds.min.x + used, current_bounds.min.y),
                current_bounds.max,
            );
        } else {
            let used = current_bounds.height() * row_fraction as f32;
            current_bounds = Rect::from_min_max(
                egui::pos2(current_bounds.min.x, current_bounds.min.y + used),
                current_bounds.max,
            );
        }

        remaining = remaining[row_len..].to_vec();
    }

    result
}

fn worst_ratio(
    row: &[(usize, u64)],
    new_item_area: f64,
    total_row_area: f64,
    w: f64,
    _total_area: f64,
    _total_remaining: u64,
) -> f64 {
    if w <= 0.0 || total_row_area <= 0.0 {
        return f64::MAX;
    }

    let row_width = total_row_area / w;
    if row_width <= 0.0 {
        return f64::MAX;
    }

    let mut worst = 0.0f64;

    // Check existing items + new item
    let all_areas: Vec<f64> = row
        .iter()
        .map(|(_, s)| *s as f64)
        .chain(std::iter::once(new_item_area))
        .collect();

    let sum: f64 = all_areas.iter().sum();
    if sum <= 0.0 {
        return f64::MAX;
    }

    for &a in &all_areas {
        if a <= 0.0 {
            continue;
        }
        let h = a / row_width;
        let ratio = if row_width > h {
            row_width / h
        } else {
            h / row_width
        };
        worst = worst.max(ratio);
    }

    worst
}
