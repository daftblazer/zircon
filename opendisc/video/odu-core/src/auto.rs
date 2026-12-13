//! Automatic menu for discs without a top menu: pages of title buttons,
//! main title first. Generated as ordinary scenes so the navigator needs no
//! special cases.

use crate::manifest::*;

const ROWS: usize = 10;
const PER_PAGE: usize = ROWS * 2;

/// Add auto-menu scenes and set `top_menu` if the disc has no usable top menu.
pub(crate) fn ensure_menu(disc: &mut Disc) {
    if disc
        .top_menu
        .as_ref()
        .is_some_and(|t| disc.scenes.contains_key(t))
    {
        return;
    }
    let titles = ordered_titles(disc);
    let mut pages: Vec<&[String]> = titles.chunks(PER_PAGE).collect();
    if pages.is_empty() {
        pages.push(&[]); // invalid disc, but still give the player a scene
    }
    for (n, page) in pages.iter().enumerate() {
        let scene = page_scene(disc, page, n, pages.len());
        disc.scenes.insert(page_id(n), scene);
    }
    disc.top_menu = Some(page_id(0));
}

fn page_id(n: usize) -> String {
    format!("_auto{}", n + 1)
}

/// Main title, then titles in group order, then the rest by number and id.
fn ordered_titles(disc: &Disc) -> Vec<String> {
    let mut out = vec![disc.main.clone()];
    for t in disc.groups.iter().flat_map(|g| &g.titles) {
        if !out.contains(t) && disc.titles.contains_key(t) {
            out.push(t.clone());
        }
    }
    let mut rest: Vec<(&String, &Title)> = disc
        .titles
        .iter()
        .filter(|(id, _)| !out.contains(id))
        .collect();
    rest.sort_by_key(|(id, t)| (t.number.unwrap_or(u32::MAX), *id));
    out.extend(rest.into_iter().map(|(id, _)| id.clone()));
    out.retain(|t| disc.titles.contains_key(t));
    out
}

fn page_scene(disc: &Disc, titles: &[String], page: usize, pages: usize) -> Scene {
    let (w, h) = (disc.canvas.width, disc.canvas.height);
    let margin = w / 12;
    let col_w = (w - 3 * margin) / 2;
    let row_h = h / 16;
    let gap = h / 108;
    let top = h / 8;
    let nav_y = h - h / 8;

    let id = |i: usize| format!("t{i}");
    let mut buttons = Vec::new();
    for (i, title_id) in titles.iter().enumerate() {
        let t = &disc.titles[title_id];
        let (col, row) = (i / ROWS, i % ROWS);
        let label = match t.number {
            Some(n) if title_id != &disc.main => format!("{n}. {}", t.name),
            _ => t.name.clone(),
        };
        // Across columns: same row, or the last right-column button if that row is empty.
        let right = (col == 0 && titles.len() > ROWS).then(|| id((i + ROWS).min(titles.len() - 1)));
        let left = (col == 1).then(|| id(i - ROWS));
        buttons.push(Button {
            id: id(i),
            label: Some(label),
            images: None,
            rect: [
                margin + col as u32 * (col_w + margin),
                top + row as u32 * (row_h + gap),
                col_w,
                row_h,
            ],
            up: (row > 0).then(|| id(i - 1)),
            down: (row + 1 < ROWS && i + 1 < titles.len()).then(|| id(i + 1)),
            left,
            right,
            visible_if: None,
            selected_if: Some(Condition::Watched(title_id.clone())),
            actions: vec![Action::Play(PlayAction {
                title: title_id.clone(),
                at: None,
            })],
        });
    }

    // Prev / Next row, reached by pressing down from the end of either column.
    let last_in_col0 = id(titles.len().min(ROWS).saturating_sub(1));
    let mut nav = Vec::new();
    if page > 0 {
        nav.push(("prev", "Previous", page_id(page - 1), margin));
    }
    if page + 1 < pages {
        nav.push(("next", "Next", page_id(page + 1), w - margin - col_w / 2));
    }
    for (bid, label, target, x) in &nav {
        buttons.push(Button {
            id: bid.to_string(),
            label: Some(label.to_string()),
            images: None,
            rect: [*x, nav_y, col_w / 2, row_h],
            up: Some(last_in_col0.clone()),
            down: None,
            left: (*bid == "next" && page > 0).then(|| "prev".to_string()),
            right: (*bid == "prev" && page + 1 < pages).then(|| "next".to_string()),
            visible_if: None,
            selected_if: None,
            actions: vec![Action::Goto(target.clone())],
        });
    }
    if let Some((first_nav, ..)) = nav.first() {
        for b in buttons
            .iter_mut()
            .filter(|b| b.down.is_none() && b.id.starts_with('t'))
        {
            b.down = Some(first_nav.to_string());
        }
    }

    Scene {
        background: None,
        overlay: false,
        focus: id(0),
        buttons,
        back: (page > 0).then(|| vec![Action::Goto(page_id(page - 1))]),
        ..Default::default()
    }
}
