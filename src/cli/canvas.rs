use std::{
    env,
    fmt::{self, Display, Formatter},
    io::{self, IsTerminal},
};
#[cfg(windows)]
use std::{ffi::c_void, os::windows::io::AsRawHandle};

/// Partly filled blocks, from one eighth to seven eighths of the height of a cell.
const EIGHTHS: [char; 7] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇'];

/// Color of a symbol. All but [`Ink::Paint`] come from the palette of the terminal and so suit its background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Text,
    Strong,
    Faint,
    #[cfg(target_os = "macos")]
    Good,
    #[cfg(target_os = "macos")]
    Bad,
    Warning,
    Paint(Paint),
}

/// Pastel for areas and bars, readable on a light and a dark background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Blue,
    Green,
    #[cfg(target_os = "macos")]
    Purple,
    #[cfg(target_os = "macos")]
    Coral,
    #[cfg(target_os = "macos")]
    Pink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cell {
    symbol: char,
    ink: Ink,
    background: Option<Paint>,
}

/// A picture made of colored characters for a terminal. Whatever does not fit is cut off.
pub struct Canvas {
    rows: Vec<Vec<Cell>>,
}

impl Paint {
    /// Index into the 256 colors that terminals share.
    fn index(self) -> u8 {
        match self {
            Self::Blue => 117,
            Self::Green => 150,
            #[cfg(target_os = "macos")]
            Self::Purple => 140,
            #[cfg(target_os = "macos")]
            Self::Coral => 209,
            #[cfg(target_os = "macos")]
            Self::Pink => 211,
        }
    }
}

impl Cell {
    const EMPTY: Self = Self {
        symbol: ' ',
        ink: Ink::Text,
        background: None,
    };

    fn write_style(
        self,
        formatter: &mut Formatter,
    ) -> fmt::Result {
        formatter.write_str("\x1b[0")?;
        if self.ink == Ink::Strong {
            formatter.write_str(";1")?;
        }
        if let Some(paint) = self.background {
            // Near-black text, because every paint is light.
            return write!(formatter, ";38;5;234;48;5;{}m", paint.index());
        }
        match self.ink {
            Ink::Text | Ink::Strong => {},
            Ink::Faint => formatter.write_str(";38;5;245")?,
            #[cfg(target_os = "macos")]
            Ink::Good => formatter.write_str(";32")?,
            #[cfg(target_os = "macos")]
            Ink::Bad => formatter.write_str(";31")?,
            Ink::Warning => formatter.write_str(";33")?,
            Ink::Paint(paint) => write!(formatter, ";38;5;{}", paint.index())?,
        }
        formatter.write_str("m")
    }
}

impl Canvas {
    /// Columns of every picture, the usual width of a new terminal window.
    pub const WIDTH: usize = 80;

    pub fn new(height: usize) -> Self {
        Self {
            rows: vec![vec![Cell::EMPTY; Self::WIDTH]; height],
        }
    }

    /// Whether standard output is a terminal that shows colors. Everything else gets plain text.
    pub fn fits_output() -> bool {
        io::stdout().is_terminal()
            && env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
            && env::var_os("TERM").is_none_or(|terminal| terminal != "dumb")
            && enable_escapes()
    }

    /// Writes `text` from column `x` on, over whatever is painted there.
    pub fn text(
        &mut self,
        x: usize,
        y: usize,
        ink: Ink,
        text: &str,
    ) {
        for (cell, symbol) in self.rows[y].iter_mut().skip(x).zip(text.chars()) {
            cell.symbol = symbol;
            cell.ink = ink;
        }
    }

    /// Writes `text` so that it ends before column `end`.
    pub fn text_before(
        &mut self,
        end: usize,
        y: usize,
        ink: Ink,
        text: &str,
    ) {
        self.text(end.saturating_sub(text.chars().count()), y, ink, text);
    }

    /// Paints a column that stands on row `bottom` and is `eighths` of a cell high.
    pub fn column(
        &mut self,
        x: usize,
        bottom: usize,
        eighths: usize,
        paint: Paint,
    ) {
        for row in &mut self.rows[bottom + 1 - eighths / 8..=bottom] {
            row[x].background = Some(paint);
        }
        if let Some(part) = (eighths % 8).checked_sub(1) {
            self.text(x, bottom - eighths / 8, Ink::Paint(paint), &EIGHTHS[part].to_string());
        }
    }

    pub fn print(&self) {
        // Without wrapping, a narrow window cuts the picture off instead of tearing it apart.
        println!("\x1b[?7l{self}\x1b[?7h");
    }

    /// Prints over the picture of the same height that was printed last.
    #[cfg(target_os = "macos")]
    pub fn reprint(&self) {
        print!("\x1b[{}A", self.rows.len());
        self.print();
    }
}

impl Display for Canvas {
    fn fmt(
        &self,
        formatter: &mut Formatter,
    ) -> fmt::Result {
        for (y, row) in self.rows.iter().enumerate() {
            if y > 0 {
                formatter.write_str("\n")?;
            }
            let used = row.iter().rposition(|cell| *cell != Cell::EMPTY).map_or(0, |last| last + 1);
            for run in row[..used].chunk_by(|a, b| (a.ink, a.background) == (b.ink, b.background)) {
                run[0].write_style(formatter)?;
                for cell in run {
                    write!(formatter, "{}", cell.symbol)?;
                }
            }
            // Clears what an earlier picture left at the end of the line.
            formatter.write_str("\x1b[0m\x1b[K")?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
fn enable_escapes() -> bool {
    true
}

/// Older Windows consoles print escape sequences as text until a program asks for their effect.
#[cfg(windows)]
fn enable_escapes() -> bool {
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 4;
    unsafe extern "system" {
        fn GetConsoleMode(
            console: *mut c_void,
            mode: *mut u32,
        ) -> i32;
        fn SetConsoleMode(
            console: *mut c_void,
            mode: u32,
        ) -> i32;
    }
    let console = io::stdout().as_raw_handle();
    let mut mode = 0;
    // SAFETY: Both functions accept any handle and fail if it is not a console; `mode` outlives the call.
    unsafe {
        GetConsoleMode(console, &mut mode) != 0
            && SetConsoleMode(console, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(test)]
mod tests {
    use crate::cli::canvas::{Canvas, Ink, Paint};

    #[test]
    fn stacks_columns_and_cuts_off_what_does_not_fit() {
        let mut canvas = Canvas::new(3);
        canvas.column(0, 2, 12, Paint::Blue);
        canvas.text(Canvas::WIDTH - 2, 0, Ink::Text, "abc");
        let drawn = canvas.to_string();
        let rows: Vec<&str> = drawn.split('\n').collect();
        assert!(rows[0].ends_with("ab\x1b[0m\x1b[K"), "{}", rows[0]);
        assert_eq!(rows[1], "\x1b[0;38;5;117m▄\x1b[0m\x1b[K");
        assert_eq!(rows[2], "\x1b[0;38;5;234;48;5;117m \x1b[0m\x1b[K");
    }

    #[test]
    fn writes_dark_text_on_paint() {
        let mut canvas = Canvas::new(1);
        canvas.column(0, 0, 8, Paint::Green);
        canvas.text_before(1, 0, Ink::Strong, "x");
        assert_eq!(canvas.to_string(), "\x1b[0;1;38;5;234;48;5;150mx\x1b[0m\x1b[K");
    }
}
