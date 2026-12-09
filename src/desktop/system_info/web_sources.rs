//! Rules for the shared web sources of the System info editor.
//!
//! Source names match without regard to case or surrounding spaces, the
//! same way validation keeps them unique.

use std::time::Instant;

use crate::overlay::model::{Header, Layout, SystemInfo, TextKind, WebSource};
use crate::web::Fetched;

/// What a secret header value shows once saved.
pub const MASK: &str = "••••••";

/// The last request the editor sent for a source.
pub struct WebResponse {
    pub result: Result<Fetched, String>,
    pub at: Instant,
}

/// The sources that the Web data elements of `layout` read, without
/// duplicates.
pub fn used_by<'a>(sources: &'a [WebSource], layout: &Layout) -> Vec<&'a WebSource> {
    sources
        .iter()
        .filter(|source| {
            layout.texts.iter().any(
                |text| matches!(&text.kind, TextKind::Web { source: name, .. } if same(name, &source.name)),
            )
        })
        .collect()
}

/// The source named `name`.
pub fn find<'a>(sources: &'a [WebSource], name: &str) -> Option<&'a WebSource> {
    sources.iter().find(|source| same(&source.name, name))
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// The Web data elements that read `name`, across every layout.
pub fn uses(info: &SystemInfo, name: &str) -> usize {
    info.layouts
        .values()
        .flat_map(|layout| &layout.texts)
        .filter(|text| matches!(&text.kind, TextKind::Web { source, .. } if same(source, name)))
        .count()
}

/// Renames a source and every Web data element that reads it.
pub fn rename(info: &mut SystemInfo, old: &str, new: &str) {
    for source in &mut info.web_sources {
        if same(&source.name, old) {
            source.name = new.to_owned();
        }
    }
    for text in info
        .layouts
        .values_mut()
        .flat_map(|layout| &mut layout.texts)
    {
        if let TextKind::Web { source, .. } = &mut text.kind
            && same(source, old)
        {
            *source = new.to_owned();
        }
    }
}

/// `base`, or `base 2`, `base 3` and so on when that name is taken.
pub fn unique_name(sources: &[WebSource], base: &str) -> String {
    let taken = |name: &str| sources.iter().any(|source| same(&source.name, name));
    if !taken(base) {
        return base.to_owned();
    }
    (2..)
        .map(|number| format!("{base} {number}"))
        .find(|name| !taken(name))
        .unwrap_or_else(|| base.to_owned())
}

/// The header value as the editor shows it before it is edited.
pub fn masked(header: &Header) -> String {
    if header.secret && !header.value.is_empty() {
        MASK.into()
    } else {
        header.value.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::model::tests::text;
    use crate::overlay::model::{Header, Layout, SystemInfo, TextKind, WebSource};

    fn web(id: u32, source: &str) -> crate::overlay::model::TextElement {
        text(
            id,
            TextKind::Web {
                source: source.into(),
                template: "{t}".into(),
                decimals: None,
                fallback: "–".into(),
            },
        )
    }

    fn source(name: &str) -> WebSource {
        WebSource {
            name: name.into(),
            url: "https://example.com".into(),
            ..WebSource::default()
        }
    }

    fn info() -> SystemInfo {
        let mut info = SystemInfo {
            web_sources: vec![source("old"), source("other")],
            ..SystemInfo::default()
        };
        info.layouts.insert(
            "small".into(),
            Layout {
                texts: vec![web(1, "old"), web(2, "other"), web(3, "old")],
                shapes: Vec::new(),
            },
        );
        info.layouts.insert(
            "large".into(),
            Layout {
                texts: vec![web(1, "old")],
                shapes: Vec::new(),
            },
        );
        info
    }

    #[test]
    fn rename_updates_elements_in_every_layout() {
        let mut info = info();
        rename(&mut info, "old", "new");
        assert_eq!(uses(&info, "new"), 3);
        assert_eq!(uses(&info, "old"), 0);
        assert_eq!(uses(&info, "other"), 1);
        assert_eq!(info.web_sources[0].name, "new");
    }

    #[test]
    fn unique_name_counts_up() {
        let sources = [source("Weather"), source("Weather 2")];
        assert_eq!(unique_name(&sources, "Weather"), "Weather 3");
        assert_eq!(unique_name(&sources, "Prices"), "Prices");
        assert_eq!(unique_name(&sources, "weather"), "weather 3");
    }

    #[test]
    fn secret_values_are_masked() {
        let mut header = Header {
            name: "Authorization".into(),
            value: "Bearer abc".into(),
            secret: true,
        };
        assert_eq!(masked(&header), "••••••");
        header.secret = false;
        assert_eq!(masked(&header), "Bearer abc");
        header.secret = true;
        header.value.clear();
        assert_eq!(masked(&header), "");
    }
}
