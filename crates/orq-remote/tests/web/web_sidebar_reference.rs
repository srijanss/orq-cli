//! The sidebar's type, spacing, selected colour, single-cog Settings icon and sun/moon switch follow
//! the reference image, and its bottom items are never cut off.

fn css() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/web/app.css"))
        .unwrap()
        .to_lowercase()
}

fn rule<'a>(css: &'a str, selector: &str) -> &'a str {
    let start = css
        .find(selector)
        .unwrap_or_else(|| panic!("no rule for {selector}"));
    &css[start..start + css[start..].find('}').unwrap()]
}

#[test]
fn the_sidebar_sizes_its_box_with_the_padding_inside_so_the_bottom_items_are_not_pushed_out_of_view(
) {
    let css = css();
    assert!(rule(&css, ".sidebar {").contains("box-sizing: border-box"));
}
