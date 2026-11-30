//! The settings screen's pages as data: what each row shows and how it can be changed.
//!
//! A feature describes its page as a list of [`Row`]s and publishes it with [`publish_rows`].
//! The screen draws whatever is published and turns the user's clicks and keys into
//! [`SettingEdited`] messages; it never reaches into a feature.

use std::ops::RangeInclusive;

use bevy::prelude::*;

/// A page's place in the screen's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageInfo {
    /// Names the page in [`SettingEdited`] and [`publish_rows`]. Unique and never shown.
    pub id: &'static str,
    /// The page's name in the list.
    pub title: &'static str,
    /// Lower comes first; pages with the same order are sorted by id.
    pub order: u16,
}

/// One line of a page: a label, an optional hint under it, a control on the right and any
/// buttons after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Names the row in [`SettingEdited`]. Unique on its page.
    pub id: &'static str,
    pub label: String,
    /// A quieter line under the label: what the choice does, or why it cannot be made.
    pub hint: Option<String>,
    pub control: Control,
    /// Buttons after the control, in order.
    pub actions: Vec<RowAction>,
}

/// A button on a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowAction {
    /// Sent back as [`Edit::Action`].
    pub id: &'static str,
    pub label: String,
}

/// What a row lets the user change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// Nothing: a line of text, or a row that only has buttons.
    None,
    /// An on/off switch.
    Toggle(bool),
    /// One of a few options, side by side.
    Choice {
        options: Vec<String>,
        selected: usize,
    },
    /// A whole number the user types, kept inside `min..=max`.
    Number { value: i64, min: i64, max: i64 },
    /// Text shown and not edited, such as an address.
    Value(String),
}

impl Control {
    /// Whether the control itself takes the keyboard. Its row's buttons always do.
    #[must_use]
    pub const fn is_interactive(&self) -> bool {
        matches!(
            self,
            Self::Toggle(_) | Self::Choice { .. } | Self::Number { .. }
        )
    }
}

impl Row {
    fn new(id: &'static str, label: impl Into<String>, control: Control) -> Self {
        Self {
            id,
            label: label.into(),
            hint: None,
            control,
            actions: Vec::new(),
        }
    }

    /// A row with an on/off switch.
    #[must_use]
    pub fn toggle(id: &'static str, label: impl Into<String>, on: bool) -> Self {
        Self::new(id, label, Control::Toggle(on))
    }

    /// A row with a choice of `options`, `selected` lit. An index past the end lights none.
    #[must_use]
    pub fn choice<S: Into<String>>(
        id: &'static str,
        label: impl Into<String>,
        options: impl IntoIterator<Item = S>,
        selected: usize,
    ) -> Self {
        Self::new(
            id,
            label,
            Control::Choice {
                options: options.into_iter().map(Into::into).collect(),
                selected,
            },
        )
    }

    /// A row with a number the user types, inside `range`.
    #[must_use]
    pub fn number(
        id: &'static str,
        label: impl Into<String>,
        value: i64,
        range: RangeInclusive<i64>,
    ) -> Self {
        Self::new(
            id,
            label,
            Control::Number {
                value,
                min: *range.start(),
                max: *range.end(),
            },
        )
    }

    /// A row showing `value`, not editable.
    #[must_use]
    pub fn value(id: &'static str, label: impl Into<String>, value: impl Into<String>) -> Self {
        Self::new(id, label, Control::Value(value.into()))
    }

    /// A row of text alone, or of buttons added with [`Row::action`].
    #[must_use]
    pub fn note(id: &'static str, label: impl Into<String>) -> Self {
        Self::new(id, label, Control::None)
    }

    /// The row with a quieter line under its label.
    #[must_use]
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// The row with a button after its control.
    #[must_use]
    pub fn action(mut self, id: &'static str, label: impl Into<String>) -> Self {
        self.actions.push(RowAction {
            id,
            label: label.into(),
        });
        self
    }
}

/// A page and its rows as last published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub info: PageInfo,
    pub rows: Vec<Row>,
}

/// Every page, in the order the screen lists them.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct SettingsPages {
    pages: Vec<Page>,
}

impl SettingsPages {
    /// Adds a page with no rows. Adding one whose id is taken changes nothing, and says so.
    pub fn add(&mut self, info: PageInfo) {
        if self.page(info.id).is_some() {
            tracing::warn!(
                page = info.id,
                "settings page added twice; keeping the first"
            );
            return;
        }
        let at = self
            .pages
            .partition_point(|page| (page.info.order, page.info.id) < (info.order, info.id));
        self.pages.insert(
            at,
            Page {
                info,
                rows: Vec::new(),
            },
        );
    }

    /// The pages in order.
    #[must_use]
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    /// The page called `id`.
    #[must_use]
    pub fn page(&self, id: &str) -> Option<&Page> {
        self.pages.iter().find(|page| page.info.id == id)
    }

    /// Where the page called `id` is in the list.
    #[must_use]
    pub fn position(&self, id: &str) -> Option<usize> {
        self.pages.iter().position(|page| page.info.id == id)
    }

    /// Whether `rows` differ from what page `id` shows. False for a page never added.
    #[must_use]
    pub fn differs(&self, id: &str, rows: &[Row]) -> bool {
        self.page(id).is_some_and(|page| page.rows != rows)
    }

    /// Replaces page `id`'s rows. A page never added is left out, and that is logged, since
    /// its rows would never be seen.
    pub fn set_rows(&mut self, id: &str, rows: Vec<Row>) {
        if let Some(page) = self.pages.iter_mut().find(|page| page.info.id == id) {
            page.rows = rows;
        } else {
            tracing::warn!(page = id, "settings rows for a page never added");
        }
    }
}

/// Publishes page `id`'s rows, marking the pages changed only when the rows differ, so the
/// screen redraws only for a real change.
pub fn publish_rows(pages: &mut ResMut<SettingsPages>, id: &str, rows: Vec<Row>) {
    if pages.differs(id, &rows) {
        pages.set_rows(id, rows);
    }
}

/// What the user did to a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Turned a switch on (`true`) or off.
    Toggle(bool),
    /// Picked the option at this index.
    Choose(usize),
    /// Entered this number, already inside the row's range.
    Number(i64),
    /// Pressed the button with this id.
    Action(&'static str),
}

/// The user changed row `row` of page `page`. The page's feature acts on it.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct SettingEdited {
    pub page: &'static str,
    pub row: &'static str,
    pub edit: Edit,
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn info(id: &'static str, order: u16) -> PageInfo {
        PageInfo {
            id,
            title: id,
            order,
        }
    }

    #[test]
    fn pages_are_listed_by_order_then_id() {
        let mut pages = SettingsPages::default();
        pages.add(info("telemetry", 90));
        pages.add(info("account", 10));
        pages.add(info("calls", 30));
        pages.add(info("appearance", 30));
        let ids: Vec<_> = pages.pages().iter().map(|page| page.info.id).collect();
        assert_eq!(ids, ["account", "appearance", "calls", "telemetry"]);
        assert_eq!(pages.position("calls"), Some(2));
    }

    #[test]
    fn a_page_added_twice_keeps_the_first() {
        let mut pages = SettingsPages::default();
        pages.add(info("calls", 30));
        pages.add(PageInfo {
            title: "Other",
            ..info("calls", 5)
        });
        assert_eq!(pages.pages().len(), 1);
        assert_eq!(pages.page("calls").map(|page| page.info.order), Some(30));
    }

    #[test]
    fn rows_for_an_unknown_page_go_nowhere() {
        let mut pages = SettingsPages::default();
        pages.set_rows("nowhere", vec![Row::note("a", "A")]);
        assert!(pages.pages().is_empty());
        assert!(!pages.differs("nowhere", &[]));
    }

    #[test]
    fn publishing_the_same_rows_does_not_mark_the_pages_changed() {
        let mut app = App::new();
        app.init_resource::<SettingsPages>();
        app.world_mut()
            .resource_mut::<SettingsPages>()
            .add(info("calls", 30));
        let publish = |on: bool| {
            move |mut pages: ResMut<SettingsPages>| {
                publish_rows(&mut pages, "calls", vec![Row::toggle("glow", "Glow", on)]);
            }
        };
        app.add_systems(Update, publish(true));
        app.update();
        app.world_mut().clear_trackers();
        app.update();
        assert!(!app.world().resource_ref::<SettingsPages>().is_changed());
    }

    #[test]
    fn the_builders_fill_in_each_kind_of_row() {
        let row = Row::number("port", "Port", 8189, 1024..=65535)
            .hint("Where OBS sends to")
            .action("reset", "Reset");
        assert_eq!(
            row.control,
            Control::Number {
                value: 8189,
                min: 1024,
                max: 65535
            }
        );
        assert_eq!(row.hint.as_deref(), Some("Where OBS sends to"));
        assert_eq!(
            row.actions,
            [RowAction {
                id: "reset",
                label: "Reset".to_owned()
            }]
        );
        assert!(row.control.is_interactive());
        assert!(!Row::value("url", "URL", "x").control.is_interactive());
        assert!(!Row::note("help", "Help").control.is_interactive());
        assert_eq!(
            Row::choice("look", "Look", ["Glow", "Edge"], 1).control,
            Control::Choice {
                options: vec!["Glow".to_owned(), "Edge".to_owned()],
                selected: 1
            }
        );
    }
}
