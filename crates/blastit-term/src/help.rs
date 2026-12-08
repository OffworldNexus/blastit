//! A help page (`cli-ux.md` §5.2): one template for every command. The caller fills it
//! from the command's own values, and this module lays it out for the capabilities of
//! the stream it goes to. Sections come in the order of §5.2, and an empty section is
//! left out. Headings take [`Role::Heading`]; the text is escaped on entry (R18).

use crate::caps::Caps;
use crate::measure;
use crate::sgr;
use crate::table::{Column, Table};
use crate::text::{Role, Text};

/// The widest a page's first line may be, `name: purpose` included (R1).
pub const TITLE_WIDTH: usize = 72;

/// The columns a usage line's continuation is indented by: the width of `Usage: `.
const USAGE_INDENT: usize = 7;

/// A help page. Build it with [`HelpPage::new`] and the adders, then [`HelpPage::render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpPage {
    name: Text,
    purpose: Text,
    about: Vec<Text>,
    usage: Vec<Text>,
    commands: Table,
    options: Table,
    examples: Table,
    exit_codes: Vec<Text>,
    see_also: Vec<Text>,
}

impl HelpPage {
    /// A page whose first line is `name: purpose`.
    pub fn new(name: &str, purpose: &str) -> Self {
        let name = Text::new(name);
        let purpose = Text::new(purpose);
        debug_assert!(
            measure::width(name.as_str()) + 2 + measure::width(purpose.as_str()) <= TITLE_WIDTH,
            "a help page's first line is at most {TITLE_WIDTH} columns: {}: {}",
            name.as_str(),
            purpose.as_str()
        );
        Self {
            name,
            purpose,
            about: Vec::new(),
            usage: Vec::new(),
            commands: Table::new(vec![Column::new(Role::Command), Column::new(Role::Info)]),
            options: Table::new(vec![Column::new(Role::Info), Column::new(Role::Info)]),
            examples: Table::new(vec![Column::new(Role::Command), Column::new(Role::Info)]),
            exit_codes: Vec::new(),
            see_also: Vec::new(),
        }
    }

    /// One paragraph of the description, wrapped to the page.
    pub fn describe(&mut self, paragraph: &str) {
        self.about.push(Text::new(paragraph));
    }

    /// One line of the usage. The first is labelled `Usage:`, the others are indented to it.
    pub fn usage(&mut self, line: &str) {
        self.usage.push(Text::new(line));
    }

    /// A row of `Commands:`: the name, and what it does.
    pub fn command(&mut self, name: &str, meaning: &str) {
        self.commands.row(&[name, meaning]);
    }

    /// A row of `Options:`: the spelling, and what it means.
    pub fn option(&mut self, spelling: &str, meaning: &str) {
        self.options.row(&[spelling, meaning]);
    }

    /// A row of `Examples:`: the command as typed, and a one-line comment.
    pub fn example(&mut self, command: &str, comment: &str) {
        self.examples.row(&[command, comment]);
    }

    /// One exit status with its meaning, such as `0 done`.
    pub fn exit_code(&mut self, meaning: &str) {
        self.exit_codes.push(Text::new(meaning));
    }

    /// One other page or link in `See also:`.
    pub fn see_also(&mut self, item: &str) {
        self.see_also.push(Text::new(item));
    }

    /// The page for `caps`: every section that has content, in the order of §5.2, a
    /// blank line between two sections, and a newline at the end of every line.
    pub fn render(&self, caps: Caps) -> String {
        let mut blocks = vec![self.title(caps)];
        if !self.about.is_empty() {
            blocks.push(
                self.about
                    .iter()
                    .map(|paragraph| wrapped(paragraph.as_str(), caps))
                    .collect(),
            );
        }
        if !self.usage.is_empty() {
            blocks.push(self.usage_block(caps));
        }
        blocks.extend(table_block(caps, "Commands:", &self.commands));
        blocks.extend(table_block(caps, "Options:", &self.options));
        blocks.extend(table_block(caps, "Examples:", &self.examples));
        if !self.exit_codes.is_empty() {
            let items = join(&self.exit_codes, caps.glyphs.separator());
            blocks.push(inline(caps, "Exit codes:", &items));
        }
        if !self.see_also.is_empty() {
            blocks.push(inline(caps, "See also:", &join(&self.see_also, ", ")));
        }
        blocks.join("\n")
    }

    /// `name: purpose`, the name in the heading role.
    fn title(&self, caps: Caps) -> String {
        let mut out = String::new();
        sgr::paint(&mut out, Role::Heading, caps.colour, self.name.as_str());
        out.push_str(": ");
        out.push_str(self.purpose.as_str());
        out.push('\n');
        out
    }

    /// `Usage:`, then the first line after it and each later line indented to it.
    fn usage_block(&self, caps: Caps) -> String {
        let mut out = String::new();
        sgr::paint(&mut out, Role::Heading, caps.colour, "Usage:");
        out.push(' ');
        for (index, line) in self.usage.iter().enumerate() {
            if index > 0 {
                out.push_str(&" ".repeat(USAGE_INDENT));
            }
            out.push_str(line.as_str());
            out.push('\n');
        }
        out
    }
}

/// A heading, then the table under it. `None` when the table has no rows.
fn table_block(caps: Caps, heading: &str, table: &Table) -> Option<String> {
    if table.is_empty() {
        return None;
    }
    let mut out = String::new();
    sgr::paint(&mut out, Role::Heading, caps.colour, heading);
    out.push('\n');
    out.push_str(&table.render(caps));
    Some(out)
}

/// A labelled sentence: the label in the heading role, then `text` wrapped to the page
/// with a hanging indent under the first word.
fn inline(caps: Caps, label: &str, text: &str) -> String {
    let indent = measure::width(label) + 1;
    let budget = caps.text_width().saturating_sub(indent).max(1);
    let mut out = String::new();
    sgr::paint(&mut out, Role::Heading, caps.colour, label);
    out.push(' ');
    for (index, line) in measure::wrap(text, budget, budget).iter().enumerate() {
        if index > 0 {
            out.push_str(&" ".repeat(indent));
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// `text` wrapped to the page width, one newline-ended line each.
fn wrapped(text: &str, caps: Caps) -> String {
    let budget = caps.text_width();
    let mut out = String::new();
    for line in measure::wrap(text, budget, budget) {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// The items of `items` in one string, joined by `separator`.
fn join(items: &[Text], separator: &str) -> String {
    items
        .iter()
        .map(Text::as_str)
        .collect::<Vec<_>>()
        .join(separator)
}
