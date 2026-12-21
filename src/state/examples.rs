//! Transient state for response examples: the two example dialogs and the
//! read-only example view.

use iced::widget::text_editor;

/// The "Save response" name dialog, for the tab it was opened from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveExampleDialog {
    pub tab_id: String,
    pub name: String,
}

/// Widget id of the save-example name field, focused on open.
pub fn save_name_input_id() -> iced::widget::Id {
    iced::widget::Id::new("save-example-name")
}

/// Widget id of the manual example dialog's name field.
pub fn create_name_input_id() -> iced::widget::Id {
    iced::widget::Id::new("create-example-name")
}

/// The "Create example" dialog: a response typed by hand for a saved
/// request.
pub struct CreateExampleDialog {
    pub collection_id: String,
    pub request_id: String,
    pub name: String,
    pub status: String,
    pub status_text: String,
    pub headers: text_editor::Content,
    pub body: text_editor::Content,
}

impl CreateExampleDialog {
    pub fn new(collection_id: String, request_id: String, name: String) -> Self {
        Self {
            collection_id,
            request_id,
            name,
            status: "200".to_owned(),
            status_text: "OK".to_owned(),
            headers: text_editor::Content::with_text("Content-Type: application/json"),
            body: text_editor::Content::new(),
        }
    }

    /// The typed status, when it is a valid HTTP status code.
    pub fn parsed_status(&self) -> Option<u16> {
        self.status.trim().parse::<u16>().ok()
    }

    /// Response headers as typed, one `Name: value` per line. Lines without
    /// a colon are ignored.
    pub fn parsed_headers(&self) -> Vec<(String, String)> {
        let mut headers: Vec<(String, String)> = self
            .headers
            .text()
            .lines()
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                let name = name.trim();
                (!name.is_empty()).then(|| (name.to_owned(), value.trim().to_owned()))
            })
            .collect();
        headers.sort_by(|a, b| {
            a.0.to_ascii_lowercase()
                .cmp(&b.0.to_ascii_lowercase())
                .then_with(|| a.0.cmp(&b.0))
        });
        headers
    }

    /// Whether the dialog has everything it needs to create an example.
    pub fn can_confirm(&self) -> bool {
        !self.name.trim().is_empty() && self.parsed_status().is_some()
    }
}

/// Which saved example the main area is showing read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExampleView {
    pub collection_id: String,
    pub request_id: String,
    pub example_id: String,
}
