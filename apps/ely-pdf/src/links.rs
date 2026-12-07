//! Links: followed, copied, opened in a chosen browser, drawn, retargeted, deleted (PDF-07).

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::OnceLock;

use ely_gpui_component::menus::{ContextMenu, Menu as Popup, MenuItem as PopupItem};
use ely_pdf_engine::{Link, Target};
use gpui::{AnyElement, ClipboardItem, Context, IntoElement, ParentElement as _, Styled as _, div, px};

use crate::layout::Placed;
use crate::pages::rect_on;
use crate::view::{Failed, PdfView};
use crate::viewer::Viewer;

/// An installed web browser able to open HTTP(S) links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Browser {
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
}

/// A target as typed: a page number or an address.
pub fn parse(typed: &str, pages: usize) -> Option<Target> {
    let typed = typed.trim();
    match typed.parse::<usize>() {
        Ok(n) => (1..=pages).contains(&n).then(|| Target::Page(n - 1, 0.0)),
        Err(_) => ely_office::outward(typed).then(|| Target::Web(typed.to_string())),
    }
}

/// A link's target as a person types it.
pub fn typed(link: &Link) -> String {
    match link.page {
        Some(page) => (page + 1).to_string(),
        None => link.uri.clone(),
    }
}

/// Installed browsers discovered from desktop entries.
pub fn browsers() -> &'static [Browser] {
    static FOUND: OnceLock<Vec<Browser>> = OnceLock::new();
    FOUND.get_or_init(discover_browsers)
}

#[cfg(target_os = "linux")]
fn discover_browsers() -> Vec<Browser> {
    let mut dirs = vec![std::path::PathBuf::from("/usr/share/applications")];
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(std::path::PathBuf::from(home).join(".local/share/applications"));
    }
    let mut found = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            if let Some(browser) = parse_desktop(&text) {
                found.insert(browser.name.clone(), browser);
            }
        }
    }
    found.into_values().collect()
}

#[cfg(not(target_os = "linux"))]
fn discover_browsers() -> Vec<Browser> {
    Vec::new()
}

/// Parses a `.desktop` file into a browser entry if it handles web links.
fn parse_desktop(text: &str) -> Option<Browser> {
    let mut in_entry = false;
    let (mut name, mut exec, mut handles_http, mut hidden) = (None, None, false, false);
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim() {
            "Name" if name.is_none() => name = Some(value.trim().to_string()),
            "Exec" if exec.is_none() => exec = Some(value.trim().to_string()),
            "NoDisplay" | "Hidden" if value.trim().eq_ignore_ascii_case("true") => hidden = true,
            "MimeType" => {
                handles_http = value
                    .split(';')
                    .any(|m| matches!(m.trim(), "x-scheme-handler/http" | "x-scheme-handler/https"));
            }
            _ => {}
        }
    }
    if hidden || !handles_http {
        return None;
    }
    let mut parts = split_exec(&exec?);
    let program = parts.first()?.clone();
    let args = parts.drain(1..).filter(|arg| !arg.starts_with('%')).collect();
    Some(Browser { name: name?, program, args })
}

/// Splits a desktop `Exec` value into tokens, stripping quotes.
fn split_exec(exec: &str) -> Vec<String> {
    let (mut out, mut current, mut quote) = (Vec::new(), String::new(), None);
    for ch in exec.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Launches `browser` with `uri`.
fn open_in_browser(browser: &Browser, uri: &str) {
    log::info!("pdf: opens a link in {}", browser.name);
    if let Err(err) = Command::new(&browser.program).args(&browser.args).arg(uri).spawn() {
        log::error!("pdf: failed to launch {}: {err}", browser.name);
    }
}

impl PdfView {
    /// Goes where `link` points; only web and mail leave.
    pub fn follow(&mut self, link: &Link, cx: &mut Context<Self>) {
        match link.page {
            Some(page) => {
                log::info!("pdf: follows a link to page {}", page + 1);
                self.show(page, link.y, cx)
            }
            None if ely_office::outward(&link.uri) => {
                log::info!("pdf: opens a link outside");
                cx.open_url(&link.uri)
            }
            None => {
                let text = Viewer::text(cx, "office.link.refused", &[]);
                cx.emit(Failed(text.to_string()))
            }
        }
    }

    /// Right-click context menus over links on `place`.
    pub fn link_marks(&self, place: &Placed, scale: f32, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(links) = self.links.get(&place.page) else {
            return Vec::new();
        };
        let size = self.sizes[place.page];
        let this = cx.entity();
        let installed = browsers();
        links
            .iter()
            .enumerate()
            .map(|(index, link)| {
                let (x, y, w, h) = rect_on(link.rect, size, self.rotate, scale);
                let open_target = link.clone();
                let view = this.clone();
                let mut popup = Popup::new().item(
                    PopupItem::new(Viewer::text(cx, "pdf.link.open", &[])).on_click(move |_, cx| {
                        view.update(cx, |v, cx| v.follow(&open_target, cx));
                    }),
                );
                if link.page.is_none() && ely_office::outward(&link.uri) {
                    let copy_uri = link.uri.clone();
                    popup = popup.item(
                        PopupItem::new(Viewer::text(cx, "pdf.link.copy", &[])).on_click(move |_, cx| {
                            log::info!("pdf: copies a link");
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_uri.clone()));
                        }),
                    );
                    if !installed.is_empty() {
                        let mut sub = Popup::new();
                        for browser in installed {
                            let browser = browser.clone();
                            let uri = link.uri.clone();
                            sub = sub.item(PopupItem::new(browser.name.clone()).on_click(move |_, _| {
                                open_in_browser(&browser, &uri);
                            }));
                        }
                        popup = popup.separator().item(PopupItem::submenu(
                            Viewer::text(cx, "pdf.link.open_with", &[]),
                            sub,
                        ));
                    }
                }
                let menu = ContextMenu::new(("pdf-link-menu", place.page * 10_000 + index), popup)
                    .size_full()
                    .child(div().size_full());
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .cursor_pointer()
                    .child(menu)
                    .into_any_element()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_is_a_page_in_range_or_a_web_or_mail_address() {
        assert_eq!(parse(" 3 ", 5), Some(Target::Page(2, 0.0)));
        assert_eq!(parse("9", 5), None);
        assert_eq!(parse("0", 5), None);
        assert_eq!(parse("https://a.b", 5), Some(Target::Web("https://a.b".into())));
        assert_eq!(parse("javascript:x", 5), None);
        assert_eq!(parse("file:///etc", 5), None);
    }

    #[test]
    fn parses_browser_desktop_entries() {
        let firefox = "\
[Desktop Entry]
Name=Firefox
Exec=/usr/lib/firefox/firefox %u
MimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;
";
        assert_eq!(
            parse_desktop(firefox),
            Some(Browser {
                name: "Firefox".into(),
                program: "/usr/lib/firefox/firefox".into(),
                args: vec![],
            })
        );

        let hidden = "\
[Desktop Entry]
Name=Hidden Browser
Exec=browser %U
NoDisplay=true
MimeType=x-scheme-handler/http;
";
        assert_eq!(parse_desktop(hidden), None);

        let non_browser = "\
[Desktop Entry]
Name=Editor
Exec=editor %F
MimeType=text/plain;
";
        assert_eq!(parse_desktop(non_browser), None);
    }
}
