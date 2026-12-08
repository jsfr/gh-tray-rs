use crate::types::*;
use muda::{ContextMenu, IsMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSEventModifierFlags, NSFont, NSFontAttributeName, NSFontDescriptorSymbolicTraits, NSMenu,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSString};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use tray_icon::Icon;

/// Actions that can be triggered from menu items.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuAction {
    OpenUrl(String),
    /// A Review row: opens like `OpenUrl`, and ⌃-click hides it.
    OpenReview(String),
    /// A row in the Hidden submenu: opens like `OpenUrl`, and ⌃-click unhides it.
    OpenHidden(String),
    CopyUrl(String),
    /// Ask which conditions the Review PR should wait for, then hide it.
    Hide(String),
    /// Put a hidden PR back in the Review group.
    Unhide(String),
    ToggleAutoStart,
    Quit,
}

/// ⌘-click on a PR row copies its link instead of opening it. ⌃-click on a
/// Review row hides it, and on a hidden row unhides it. Every other row keeps
/// its action.
///
/// Neither is Option, the usual macOS modifier for an alternate menu action:
/// tiling window managers claim Option-click for themselves, and the click then
/// never reaches the menu. Shift is not used either, because Shift-clicks did
/// not always register.
pub fn apply_modifier(action: MenuAction, held: NSEventModifierFlags) -> MenuAction {
    let command = held.contains(NSEventModifierFlags::Command);
    let control = held.contains(NSEventModifierFlags::Control);
    match action {
        MenuAction::OpenUrl(url) | MenuAction::OpenReview(url) | MenuAction::OpenHidden(url)
            if command =>
        {
            MenuAction::CopyUrl(url)
        }
        MenuAction::OpenReview(url) if control => MenuAction::Hide(url),
        MenuAction::OpenHidden(url) if control => MenuAction::Unhide(url),
        other => other,
    }
}

/// State marker when there is no draft flag, conflict or check result. An
/// emoji keeps the label aligned with rows that have a state.
const UNKNOWN_STATE: &str = "\u{2753} "; // ❓ Unknown state

/// State marker for My PRs and Assigned: the first match wins. A queued PR
/// outranks its own check results: the merge queue decides from there.
pub fn state_marker(pr: &PullRequest) -> &'static str {
    match (
        pr.is_draft,
        pr.has_conflicts,
        pr.in_merge_queue,
        &pr.check_status,
    ) {
        (true, _, _, _) => "\u{1F6A7} ",                      // 🚧 Draft
        (_, true, _, _) => "\u{2694}\u{FE0F} ",               // ⚔️ Conflicts
        (_, _, true, _) => "\u{1F682} ",                      // 🚂 Queued to merge
        (_, _, _, Some(CheckStatus::Failure)) => "\u{274C} ", // ❌ Check failure
        (_, _, _, Some(CheckStatus::Pending)) => "\u{23F3} ", // ⏳ Check pending
        (_, _, _, Some(CheckStatus::Success)) => "\u{2705} ", // ✅ Check success
        _ => UNKNOWN_STATE,
    }
}

/// Review marker for My PRs and Assigned. It shows even when the state marker
/// reports a draft or a failure.
pub fn review_marker(pr: &PullRequest) -> &'static str {
    match &pr.review_status {
        Some(ReviewStatus::ChangesRequested) => "\u{1F44E} ", // 👎 Changes requested
        Some(ReviewStatus::Approved) => "\u{1F44D} ",         // 👍 Approved
        Some(ReviewStatus::Commented) => "\u{1F4AC} ",        // 💬 Review comments
        None => "\u{1F440} ",                                 // 👀 No review yet
    }
}

/// Prefix for My PRs and Assigned: state marker, then review marker.
pub fn status_prefix(pr: &PullRequest) -> String {
    format!("{}{}", state_marker(pr), review_marker(pr))
}

/// The PR title with its tags in front: `[5/7] ` for its place in a PR stack,
/// then `[A] ` when auto-merge is enabled.
fn display_title(pr: &PullRequest) -> String {
    let stack = pr.stack.map_or(String::new(), |(position, size)| {
        format!("[{position}/{size}] ")
    });
    let auto_merge = if pr.auto_merge_enabled { "[A] " } else { "" };
    format!("{stack}{auto_merge}{}", pr.title)
}

/// Prefix for the Review group. An open review request for the viewer, such
/// as a re-request after changes were requested, overrides the viewer's
/// latest review.
pub fn review_prefix(pr: &PullRequest) -> String {
    let marker = if pr.viewer_review_requested {
        "\u{1F440} " // 👀 Review requested
    } else {
        match &pr.viewer_review_state {
            Some(ViewerReviewState::Approved) => "\u{1F44D} ", // 👍 Approved
            Some(ViewerReviewState::ChangesRequested) => "\u{1F44E} ", // 👎 Changes requested
            Some(ViewerReviewState::Commented) => "\u{1F4AC} ", // 💬 Commented
            None => "\u{1F440} ",                              // 👀 Review requested
        }
    };
    marker.to_string()
}

/// Extract repo name from "owner/repo" format.
fn repo_name(name_with_owner: &str) -> &str {
    name_with_owner
        .split_once('/')
        .map_or(name_with_owner, |(_, name)| name)
}

/// Group items by their PR's "owner/repo". Repos are sorted by name, then
/// owner, and items within a repo by PR number, highest first. The order does
/// not depend on the order of `items`, so the menu does not shuffle when a PR
/// is updated.
fn group_by_repo<T>(items: &[T], pr_of: impl Fn(&T) -> &PullRequest) -> Vec<(&str, Vec<&T>)> {
    let mut sorted: Vec<&T> = items.iter().collect();
    sorted.sort_by_cached_key(|item| {
        let pr = pr_of(item);
        (
            repo_name(&pr.repository).to_lowercase(),
            pr.repository.clone(),
            Reverse(pr.number),
        )
    });

    let mut groups: Vec<(&str, Vec<&T>)> = Vec::new();
    for item in sorted {
        let repo = pr_of(item).repository.as_str();
        match groups.iter_mut().find(|(r, _)| *r == repo) {
            Some((_, members)) => members.push(item),
            None => groups.push((repo, vec![item])),
        }
    }
    groups
}

/// Repo names that more than one owner uses anywhere in the menu.
fn ambiguous_repo_names(group: &PullRequestGroup) -> HashSet<&str> {
    let mut owners: HashMap<&str, HashSet<&str>> = HashMap::new();
    for pr in group
        .mine
        .iter()
        .chain(&group.assigned)
        .chain(&group.needs_review)
        .chain(group.hidden.iter().map(|(pr, _)| pr))
    {
        owners
            .entry(repo_name(&pr.repository))
            .or_default()
            .insert(&pr.repository);
    }
    owners
        .into_iter()
        .filter(|(_, full_names)| full_names.len() > 1)
        .map(|(name, _)| name)
        .collect()
}

/// Header for a repo group: the repo name, or "owner/repo" when the name alone
/// is ambiguous.
fn repo_label<'a>(name_with_owner: &'a str, ambiguous: &HashSet<&str>) -> &'a str {
    let name = repo_name(name_with_owner);
    if ambiguous.contains(name) {
        name_with_owner
    } else {
        name
    }
}

/// Width and height of the tray icon in pixels.
const ICON_SIZE: u32 = 32;

/// Render a count as a 32x32 RGBA icon (number on colored circle).
pub fn render_icon(text: &str, is_dark: bool) -> Icon {
    Icon::from_rgba(render_icon_rgba(text, is_dark), ICON_SIZE, ICON_SIZE)
        .expect("Failed to create icon")
}

/// The pixel work behind [`render_icon`], kept separate so it can be tested
/// without building a real tray icon.
fn render_icon_rgba(text: &str, is_dark: bool) -> Vec<u8> {
    use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};

    let size = ICON_SIZE;
    let (bg, fg) = if is_dark {
        ([255, 255, 255, 255], [30, 30, 30])
    } else {
        ([60, 60, 60, 255], [255, 255, 255])
    };

    let mut pixels = vec![0u8; (size * size * 4) as usize];

    // Draw filled circle
    let center = (size / 2) as f32;
    let radius = (size / 2 - 1) as f32;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            if dx * dx + dy * dy <= radius * radius {
                let i = ((y * size + x) * 4) as usize;
                pixels[i..i + 4].copy_from_slice(&bg);
            }
        }
    }

    // Draw text centered on the circle using font metrics
    let font_data = include_bytes!("../assets/Inter-Bold.ttf");
    let font = FontRef::try_from_slice(font_data).expect("Failed to load embedded font");

    let scale = if text.len() > 2 { 18.0 } else { 24.0 };
    let px_scale = PxScale::from(scale);
    let scaled_font = font.as_scaled(px_scale);

    // Measure actual text width using glyph advances
    let text_width: f32 = text
        .chars()
        .map(|c| {
            let glyph_id = scaled_font.glyph_id(c);
            scaled_font.h_advance(glyph_id)
        })
        .sum();

    // Vertical centering: the glyph origin sits on the baseline, one ascent
    // below the top of the text line. Digits have no descenders, so the visual
    // height is just the ascent.
    let ascent = scaled_font.ascent();
    let x_offset = ((size as f32 - text_width) / 2.0).round() as i32;
    let y_offset = ((size as f32 - ascent) / 2.0).round() as i32;

    // Walk the baseline, blending each glyph's coverage over the circle
    let mut caret = 0.0;
    for ch in text.chars() {
        let glyph_id = scaled_font.glyph_id(ch);
        let glyph = glyph_id.with_scale_and_position(px_scale, point(caret, ascent));
        caret += scaled_font.h_advance(glyph_id);

        let Some(outlined) = font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outlined.px_bounds();
        let origin_x = x_offset + bounds.min.x.round() as i32;
        let origin_y = y_offset + bounds.min.y.round() as i32;

        outlined.draw(|glyph_x, glyph_y, coverage| {
            let x = origin_x + glyph_x as i32;
            let y = origin_y + glyph_y as i32;
            if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 {
                return;
            }
            let i = ((y as u32 * size + x as u32) * 4) as usize;
            blend_over(&mut pixels[i..i + 4], fg, coverage.clamp(0.0, 1.0));
        });
    }

    pixels
}

/// Composite `rgb` over one RGBA pixel with the given coverage, source-over.
fn blend_over(dst: &mut [u8], rgb: [u8; 3], coverage: f32) {
    let dst_alpha = f32::from(dst[3]) / 255.0;
    let out_alpha = coverage + dst_alpha * (1.0 - coverage);
    if out_alpha <= 0.0 {
        return;
    }

    for channel in 0..3 {
        let src = f32::from(rgb[channel]) / 255.0;
        let existing = f32::from(dst[channel]) / 255.0;
        let blended = (src * coverage + existing * dst_alpha * (1.0 - coverage)) / out_alpha;
        dst[channel] = (blended * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// Build the full tray menu from a PR group.
pub fn build_menu(
    group: &PullRequestGroup,
    is_stale: bool,
    last_updated: Option<&str>,
    auto_start_enabled: bool,
) -> (Menu, HashMap<MenuId, MenuAction>) {
    let menu = Menu::new();
    let mut actions = HashMap::new();
    let ambiguous = ambiguous_repo_names(group);

    add_section(
        &menu,
        &mut actions,
        "My PRs",
        &group.mine,
        status_prefix,
        MenuAction::OpenUrl,
        &ambiguous,
    );
    add_section(
        &menu,
        &mut actions,
        "Assigned",
        &group.assigned,
        status_prefix,
        MenuAction::OpenUrl,
        &ambiguous,
    );
    add_section(
        &menu,
        &mut actions,
        "Review",
        &group.needs_review,
        review_prefix,
        MenuAction::OpenReview,
        &ambiguous,
    );
    add_hidden(&menu, &mut actions, group, &ambiguous);

    let _ = menu.append(&PredefinedMenuItem::separator());

    // Modifier clicks are invisible in the menu, so name them
    if group.total_count() > 0 || !group.hidden.is_empty() {
        let hint = if group.needs_review.is_empty() && group.hidden.is_empty() {
            "\u{2318}-click copies a link"
        } else {
            "\u{2318}-click copies a link, \u{2303}-click hides or unhides a review"
        };
        let hint_item = MenuItem::new(hint, false, None);
        let _ = menu.append(&hint_item);
    }

    // Last updated timestamp
    let timestamp_text = match (is_stale, last_updated) {
        (true, Some(ts)) => format!("\u{26A0} Last updated: {ts}"),
        (false, Some(ts)) => format!("Last updated: {ts}"),
        _ => "Last updated: never".to_string(),
    };
    let ts_item = MenuItem::with_id(
        MenuId::new("timestamp"),
        &timestamp_text,
        false, // disabled
        None,
    );
    let _ = menu.append(&ts_item);

    // Auto-start toggle
    let auto_text = if auto_start_enabled {
        "Auto-start: On"
    } else {
        "Auto-start: Off"
    };
    let auto_item = MenuItem::new(auto_text, true, None);
    actions.insert(auto_item.id().clone(), MenuAction::ToggleAutoStart);
    let _ = menu.append(&auto_item);

    let _ = menu.append(&PredefinedMenuItem::separator());

    let quit_item = MenuItem::new("Quit", true, None);
    actions.insert(quit_item.id().clone(), MenuAction::Quit);
    let _ = menu.append(&quit_item);

    (menu, actions)
}

fn add_section(
    menu: &Menu,
    actions: &mut HashMap<MenuId, MenuAction>,
    header: &str,
    prs: &[PullRequest],
    prefix_fn: fn(&PullRequest) -> String,
    action_fn: fn(String) -> MenuAction,
    ambiguous: &HashSet<&str>,
) {
    if prs.is_empty() {
        return;
    }

    append_header(menu, header);
    let rows: Vec<Row> = prs
        .iter()
        .map(|pr| {
            let label = format!("{}#{} {}", prefix_fn(pr), pr.number, display_title(pr));
            (pr, label, action_fn(pr.url.clone()))
        })
        .collect();
    append_by_repo(menu, actions, &rows, ambiguous);
}

/// A PR row: the PR, its label and its action.
type Row<'a> = (&'a PullRequest, String, MenuAction);

/// The top-level menu and submenus both take rows.
trait Rows: ContextMenu {
    fn push(&self, item: &dyn IsMenuItem);
}

impl Rows for Menu {
    fn push(&self, item: &dyn IsMenuItem) {
        let _ = self.append(item);
    }
}

impl Rows for Submenu {
    fn push(&self, item: &dyn IsMenuItem) {
        let _ = self.append(item);
    }
}

/// Append rows grouped under a header per repo, one indentation level in.
fn append_by_repo(
    menu: &impl Rows,
    actions: &mut HashMap<MenuId, MenuAction>,
    rows: &[Row],
    ambiguous: &HashSet<&str>,
) {
    for (repo, repo_rows) in group_by_repo(rows, |row| row.0) {
        // Repo header (disabled menu item, acts as label)
        menu.push(&MenuItem::new(repo_label(repo, ambiguous), false, None));

        for (pr, label, action) in repo_rows {
            let item = MenuItem::new(label, true, None);
            actions.insert(item.id().clone(), action.clone());
            append_indented(menu, &item, pr);
        }
    }
}

/// Section header: a disabled item that acts as a label, then a separator.
fn append_header(menu: &Menu, header: &str) {
    let _ = menu.append(&MenuItem::new(header, false, None));
    let _ = menu.append(&PredefinedMenuItem::separator());
}

/// The "Hidden (N)" submenu at the end of the Review section, grouped by repo
/// like the main sections.
fn add_hidden(
    menu: &Menu,
    actions: &mut HashMap<MenuId, MenuAction>,
    group: &PullRequestGroup,
    ambiguous: &HashSet<&str>,
) {
    if group.hidden.is_empty() {
        return;
    }
    if group.needs_review.is_empty() {
        append_header(menu, "Review");
    }

    let submenu = Submenu::new(format!("Hidden ({})", group.hidden.len()), true);
    let rows: Vec<Row> = group
        .hidden
        .iter()
        .map(|(pr, conditions)| {
            let action = MenuAction::OpenHidden(pr.url.clone());
            (pr, hidden_label(pr, conditions), action)
        })
        .collect();
    append_by_repo(&submenu, actions, &rows, ambiguous);
    let _ = menu.append(&submenu);
}

/// A hidden PR's row: a Review row plus what it waits for.
fn hidden_label(pr: &PullRequest, conditions: &[HideCondition]) -> String {
    let waiting: Vec<&str> = conditions.iter().map(|c| c.short_label()).collect();
    format!(
        "{}#{} {} (waiting for {})",
        review_prefix(pr),
        pr.number,
        display_title(pr),
        waiting.join(", ")
    )
}

/// Append a PR's item one indentation level in, under its repo header. A PR
/// labelled stale shows in italics.
fn append_indented(menu: &impl Rows, item: &MenuItem, pr: &PullRequest) {
    menu.push(item);

    // muda has no indentation or font API, so set them on the NSMenuItem it just added
    // SAFETY: `ns_menu` points to the NSMenu that `menu` owns and keeps alive.
    let ns_menu = unsafe { &*menu.ns_menu().cast::<NSMenu>() };
    let Some(ns_item) = ns_menu.itemAtIndex(ns_menu.numberOfItems() - 1) else {
        return;
    };
    ns_item.setIndentationLevel(1);
    if pr.is_labelled_stale {
        ns_item.setAttributedTitle(Some(&italic(&ns_item.title())));
    }
}

/// `text` in the italic variant of the menu font.
fn italic(text: &NSString) -> Retained<NSAttributedString> {
    let font = NSFont::menuFontOfSize(0.0);
    let descriptor = font
        .fontDescriptor()
        .fontDescriptorWithSymbolicTraits(NSFontDescriptorSymbolicTraits::TraitItalic);
    let italic = NSFont::fontWithDescriptor_size(&descriptor, font.pointSize()).unwrap_or(font);
    // SAFETY: NSFontAttributeName is an immutable static string.
    let key = unsafe { NSFontAttributeName };
    let attributes = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[&italic]);
    // SAFETY: NSFontAttributeName takes an NSFont.
    unsafe { NSAttributedString::new_with_attributes(text, &attributes) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAFT: &str = "\u{1F6A7} ";
    const CONFLICTS: &str = "\u{2694}\u{FE0F} ";
    const QUEUED: &str = "\u{1F682} ";
    const FAILURE: &str = "\u{274C} ";
    const PENDING: &str = "\u{23F3} ";
    const SUCCESS: &str = "\u{2705} ";
    const THUMBS_UP: &str = "\u{1F44D} ";
    const THUMBS_DOWN: &str = "\u{1F44E} ";
    const COMMENTS: &str = "\u{1F4AC} ";
    const EYES: &str = "\u{1F440} ";

    #[test]
    fn state_marker_priority_order() {
        let mut pr = make_test_pr(1);
        pr.is_draft = true;
        pr.has_conflicts = true;
        pr.in_merge_queue = true;
        pr.check_status = Some(CheckStatus::Failure);
        assert_eq!(state_marker(&pr), DRAFT);

        pr.is_draft = false;
        assert_eq!(state_marker(&pr), CONFLICTS);

        pr.has_conflicts = false;
        assert_eq!(state_marker(&pr), QUEUED);

        pr.in_merge_queue = false;
        assert_eq!(state_marker(&pr), FAILURE);

        pr.check_status = Some(CheckStatus::Pending);
        assert_eq!(state_marker(&pr), PENDING);

        pr.check_status = Some(CheckStatus::Success);
        assert_eq!(state_marker(&pr), SUCCESS);

        pr.check_status = None;
        assert_eq!(state_marker(&pr), UNKNOWN_STATE);
    }

    #[test]
    fn state_marker_ignores_review_status() {
        let mut pr = make_test_pr(1);
        pr.review_status = Some(ReviewStatus::ChangesRequested);
        assert_eq!(state_marker(&pr), UNKNOWN_STATE);
    }

    #[test]
    fn review_marker_covers_every_review_status() {
        let mut pr = make_test_pr(1);
        assert_eq!(review_marker(&pr), EYES);

        pr.review_status = Some(ReviewStatus::Commented);
        assert_eq!(review_marker(&pr), COMMENTS);

        pr.review_status = Some(ReviewStatus::Approved);
        assert_eq!(review_marker(&pr), THUMBS_UP);

        pr.review_status = Some(ReviewStatus::ChangesRequested);
        assert_eq!(review_marker(&pr), THUMBS_DOWN);
    }

    #[test]
    fn status_prefix_puts_state_before_review() {
        let mut pr = make_test_pr(1);
        pr.check_status = Some(CheckStatus::Success);
        assert_eq!(status_prefix(&pr), format!("{SUCCESS}{EYES}"));

        pr.check_status = Some(CheckStatus::Failure);
        pr.review_status = Some(ReviewStatus::Approved);
        assert_eq!(status_prefix(&pr), format!("{FAILURE}{THUMBS_UP}"));

        pr.is_draft = true;
        pr.review_status = Some(ReviewStatus::Commented);
        assert_eq!(status_prefix(&pr), format!("{DRAFT}{COMMENTS}"));
    }

    #[test]
    fn status_prefix_without_state_keeps_alignment() {
        let pr = make_test_pr(1);
        assert_eq!(status_prefix(&pr), format!("{UNKNOWN_STATE}{EYES}"));
    }

    #[test]
    fn display_title_tags_stack_then_auto_merge() {
        let mut pr = make_test_pr(1);
        assert_eq!(display_title(&pr), "PR 1");

        pr.stack = Some((5, 7));
        assert_eq!(display_title(&pr), "[5/7] PR 1");

        pr.auto_merge_enabled = true;
        assert_eq!(display_title(&pr), "[5/7] [A] PR 1");

        pr.stack = None;
        assert_eq!(display_title(&pr), "[A] PR 1");
    }

    #[test]
    fn italic_uses_an_italic_menu_font() {
        let text = italic(&NSString::from_str("PR 1"));
        assert_eq!(text.string().to_string(), "PR 1");

        // SAFETY: NSFontAttributeName is an immutable static string.
        let key = unsafe { NSFontAttributeName };
        let font = unsafe { text.attribute_atIndex_effectiveRange(key, 0, std::ptr::null_mut()) }
            .and_then(|font| font.downcast::<NSFont>().ok())
            .expect("font attribute");
        let traits = font.fontDescriptor().symbolicTraits();
        assert!(traits.contains(NSFontDescriptorSymbolicTraits::TraitItalic));
    }

    #[test]
    fn repo_name_extracts_after_slash() {
        assert_eq!(repo_name("owner/repo"), "repo");
        assert_eq!(repo_name("repo"), "repo");
    }

    #[test]
    fn group_by_repo_sorts_repos_by_name_and_prs_newest_first() {
        let prs = [
            pr_in("org/app", 1),
            pr_in("org/api", 2),
            pr_in("org/app", 3),
            pr_in("org/Zed", 4),
        ];
        let expected = [
            ("org/api", vec![2]),
            ("org/app", vec![3, 1]),
            ("org/Zed", vec![4]),
        ];
        assert_eq!(pr_numbers(&group_by_repo(&prs, |pr| pr)), expected);

        let reversed: Vec<_> = prs.iter().rev().cloned().collect();
        assert_eq!(pr_numbers(&group_by_repo(&reversed, |pr| pr)), expected);
    }

    #[test]
    fn group_by_repo_keeps_owners_apart() {
        let prs = [pr_in("two/app", 2), pr_in("one/app", 1)];
        assert_eq!(
            pr_numbers(&group_by_repo(&prs, |pr| pr)),
            [("one/app", vec![1]), ("two/app", vec![2])]
        );
    }

    #[test]
    fn group_by_repo_of_no_prs_is_empty() {
        let prs: [PullRequest; 0] = [];
        assert!(group_by_repo(&prs, |pr| pr).is_empty());
    }

    #[test]
    fn ambiguous_repo_names_spans_all_sections() {
        let group = PullRequestGroup {
            mine: vec![pr_in("one/app", 1), pr_in("org/lib", 2)],
            assigned: vec![],
            needs_review: vec![pr_in("two/app", 3), pr_in("org/lib", 4)],
            hidden: vec![],
        };
        assert_eq!(ambiguous_repo_names(&group), HashSet::from(["app"]));
    }

    #[test]
    fn repo_label_names_the_owner_only_when_ambiguous() {
        let ambiguous = HashSet::from(["app"]);
        assert_eq!(repo_label("one/app", &ambiguous), "one/app");
        assert_eq!(repo_label("org/lib", &ambiguous), "lib");
    }

    #[test]
    #[ignore = "muda::Menu requires main thread on macOS"]
    fn build_menu_includes_all_sections() {
        let group = PullRequestGroup {
            mine: vec![make_test_pr(1)],
            assigned: vec![make_test_pr(4)],
            needs_review: vec![make_test_pr(2), make_test_pr(3)],
            hidden: vec![],
        };
        let (_, actions) = build_menu(&group, false, Some("12:00:00"), false);
        // 4 PR items + auto-start + quit = 6 actions
        assert_eq!(actions.len(), 6);
    }

    #[test]
    #[ignore = "muda::Menu requires main thread on macOS"]
    fn build_menu_skips_empty_sections() {
        let group = PullRequestGroup {
            mine: vec![make_test_pr(1)],
            assigned: vec![],
            needs_review: vec![],
            hidden: vec![],
        };
        let (_, actions) = build_menu(&group, false, Some("12:00:00"), false);
        // 1 PR item + auto-start + quit = 3 actions
        assert_eq!(actions.len(), 3);
    }

    fn make_test_pr(n: u32) -> PullRequest {
        PullRequest {
            title: format!("PR {n}"),
            url: format!("https://example.com/{n}"),
            number: n,
            repository: "org/repo".to_string(),
            is_draft: false,
            check_status: None,
            review_status: None,
            viewer_review_state: None,
            viewer_review_requested: false,
            has_conflicts: false,
            is_mergeable: false,
            in_merge_queue: false,
            auto_merge_enabled: false,
            approved_by_other: false,
            stack: None,
            is_labelled_stale: false,
        }
    }

    fn pr_in(repository: &str, n: u32) -> PullRequest {
        PullRequest {
            repository: repository.to_string(),
            ..make_test_pr(n)
        }
    }

    fn pr_numbers<'a>(groups: &[(&'a str, Vec<&PullRequest>)]) -> Vec<(&'a str, Vec<u32>)> {
        groups
            .iter()
            .map(|(repo, prs)| (*repo, prs.iter().map(|pr| pr.number).collect()))
            .collect()
    }

    fn pixel(buf: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * ICON_SIZE + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    /// Fully covered glyph pixels land within a channel or two of the
    /// foreground colour, depending on how coverage is composited.
    fn is_opaque_fg(p: [u8; 4], fg: [u8; 3]) -> bool {
        p[3] == 255 && (0..3).all(|i| p[i].abs_diff(fg[i]) <= 3)
    }

    const LIGHT_FG: [u8; 3] = [255, 255, 255];

    #[test]
    fn icon_buffer_is_32x32_rgba() {
        let buf = render_icon_rgba("8", false);
        assert_eq!(buf.len() as u32, ICON_SIZE * ICON_SIZE * 4);
    }

    #[test]
    fn icon_corners_stay_transparent() {
        let buf = render_icon_rgba("8", false);
        assert_eq!(pixel(&buf, 0, 0)[3], 0);
        assert_eq!(pixel(&buf, ICON_SIZE - 1, ICON_SIZE - 1)[3], 0);
    }

    #[test]
    fn icon_circle_is_filled_with_the_background_colour() {
        // (2, 16) is inside the circle and clear of the glyphs
        assert_eq!(
            pixel(&render_icon_rgba("8", false), 2, 16),
            [60, 60, 60, 255]
        );
        assert_eq!(
            pixel(&render_icon_rgba("8", true), 2, 16),
            [255, 255, 255, 255]
        );
    }

    #[test]
    fn icon_draws_the_text_in_the_foreground_colour() {
        let buf = render_icon_rgba("8", false);
        let fg_pixels = (0..ICON_SIZE)
            .flat_map(|y| (0..ICON_SIZE).map(move |x| (x, y)))
            .filter(|&(x, y)| is_opaque_fg(pixel(&buf, x, y), LIGHT_FG))
            .count();
        assert!(fg_pixels > 10, "expected glyph pixels, found {fg_pixels}");
    }

    #[test]
    fn icon_text_is_centred() {
        let buf = render_icon_rgba("8", false);
        let lit: Vec<(u32, u32)> = (0..ICON_SIZE)
            .flat_map(|y| (0..ICON_SIZE).map(move |x| (x, y)))
            .filter(|&(x, y)| is_opaque_fg(pixel(&buf, x, y), LIGHT_FG))
            .collect();
        let mid_x = (lit.iter().map(|&(x, _)| x).min().unwrap()
            + lit.iter().map(|&(x, _)| x).max().unwrap())
            / 2;
        let mid_y = (lit.iter().map(|&(_, y)| y).min().unwrap()
            + lit.iter().map(|&(_, y)| y).max().unwrap())
            / 2;
        assert!(mid_x.abs_diff(ICON_SIZE / 2) <= 3, "x centre off: {mid_x}");
        assert!(mid_y.abs_diff(ICON_SIZE / 2) <= 3, "y centre off: {mid_y}");
    }

    #[test]
    fn dark_and_light_icons_differ() {
        assert_ne!(render_icon_rgba("8", true), render_icon_rgba("8", false));
    }

    const URL: &str = "https://example.com/1";
    const NONE: NSEventModifierFlags = NSEventModifierFlags::empty();
    const COMMAND: NSEventModifierFlags = NSEventModifierFlags::Command;
    const CONTROL: NSEventModifierFlags = NSEventModifierFlags::Control;

    fn open(url: &str) -> MenuAction {
        MenuAction::OpenUrl(url.to_string())
    }

    fn open_review(url: &str) -> MenuAction {
        MenuAction::OpenReview(url.to_string())
    }

    #[test]
    fn command_click_on_a_pr_copies_the_url() {
        let copy = MenuAction::CopyUrl(URL.to_string());
        assert_eq!(apply_modifier(open(URL), COMMAND), copy);
        assert_eq!(apply_modifier(open_review(URL), COMMAND), copy);
    }

    #[test]
    fn plain_click_on_a_pr_opens_the_url() {
        assert_eq!(apply_modifier(open(URL), NONE), open(URL));
        assert_eq!(apply_modifier(open_review(URL), NONE), open_review(URL));
    }

    #[test]
    fn control_click_hides_only_review_prs() {
        assert_eq!(
            apply_modifier(open_review(URL), CONTROL),
            MenuAction::Hide(URL.to_string())
        );
        assert_eq!(apply_modifier(open(URL), CONTROL), open(URL));
    }

    #[test]
    fn hidden_rows_open_copy_and_unhide() {
        let hidden = MenuAction::OpenHidden(URL.to_string());
        assert_eq!(apply_modifier(hidden.clone(), NONE), hidden);
        assert_eq!(
            apply_modifier(hidden.clone(), COMMAND),
            MenuAction::CopyUrl(URL.to_string())
        );
        assert_eq!(
            apply_modifier(hidden, CONTROL),
            MenuAction::Unhide(URL.to_string())
        );
    }

    #[test]
    fn modifier_clicks_on_other_rows_keep_their_action() {
        for held in [COMMAND, CONTROL] {
            assert_eq!(apply_modifier(MenuAction::Quit, held), MenuAction::Quit);
            assert_eq!(
                apply_modifier(MenuAction::ToggleAutoStart, held),
                MenuAction::ToggleAutoStart
            );
        }
    }

    #[test]
    fn hidden_label_says_what_the_pr_waits_for() {
        let pr = make_test_pr(7);
        let conditions = [HideCondition::ApprovedByOther, HideCondition::ChecksGreen];
        assert_eq!(
            hidden_label(&pr, &conditions),
            format!("{EYES}#7 PR 7 (waiting for approval, green CI)")
        );
    }

    #[test]
    fn review_prefix_uses_viewer_review_state() {
        let mut pr = make_test_pr(1);
        pr.has_conflicts = true;
        pr.check_status = Some(CheckStatus::Failure);
        pr.review_status = Some(ReviewStatus::Approved);

        pr.viewer_review_state = Some(ViewerReviewState::Approved);
        assert_eq!(review_prefix(&pr), THUMBS_UP);

        pr.viewer_review_state = Some(ViewerReviewState::ChangesRequested);
        assert_eq!(review_prefix(&pr), THUMBS_DOWN);

        pr.viewer_review_state = Some(ViewerReviewState::Commented);
        assert_eq!(review_prefix(&pr), COMMENTS);

        pr.viewer_review_state = None;
        assert_eq!(review_prefix(&pr), EYES);
    }

    #[test]
    fn review_request_overrides_viewer_review_state() {
        let mut pr = make_test_pr(1);
        pr.viewer_review_requested = true;
        for state in [
            ViewerReviewState::Approved,
            ViewerReviewState::ChangesRequested,
            ViewerReviewState::Commented,
        ] {
            pr.viewer_review_state = Some(state);
            assert_eq!(review_prefix(&pr), EYES);
        }
    }
}
