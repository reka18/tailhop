//! The arrow-key host picker.

use std::io::{self, Write};

use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{self, ClearType};
use crossterm::{execute, queue};

use crate::color;
use crate::config::Host;
use crate::probe::Reach;

/// Up/Down (or k/j) to move, 1-9 to jump, Enter to pick, q/Esc/Ctrl-C to quit.
/// Returns the picked index, or `None` if the user quit.
pub fn select(hosts: &[Host], reach: &[Reach]) -> io::Result<Option<usize>> {
    let mut out = io::stdout();
    let _raw = RawMode::enable(&mut out)?;
    let count = hosts.len();
    let mut selected = 0;

    draw(&mut out, hosts, reach, selected)?;
    loop {
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => selected = (selected + count - 1) % count,
            KeyCode::Down | KeyCode::Char('j') => selected = (selected + 1) % count,
            KeyCode::Char(c @ '1'..='9') => {
                let n = usize::from(c as u8 - b'0');
                if n <= count {
                    selected = n - 1;
                }
            }
            KeyCode::Enter => return Ok(Some(selected)),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(None),
            KeyCode::Char('q' | 'Q') | KeyCode::Esc => return Ok(None),
            _ => continue,
        }
        queue!(out, cursor::MoveUp(count as u16))?;
        draw(&mut out, hosts, reach, selected)?;
    }
}

fn draw(out: &mut impl Write, hosts: &[Host], reach: &[Reach], selected: usize) -> io::Result<()> {
    let width = hosts.iter().map(|h| h.label().len()).max().unwrap_or(0);
    for (i, (host, reach)) in hosts.iter().zip(reach).enumerate() {
        let line = format!("{}. ssh {:<width$}", i + 1, host.label());
        let line = if i == selected {
            color::reverse(format!("> {line}"))
        } else {
            format!("  {line}")
        };
        queue!(out, terminal::Clear(ClearType::UntilNewLine))?;
        // Raw mode: a bare \n wouldn't return to column 0.
        write!(out, "{line}  {}\r\n", reach.tag(&host.tailnet))?;
    }
    out.flush()
}

/// Raw mode with the cursor hidden, undone on drop (including on panic).
struct RawMode;

impl RawMode {
    fn enable(out: &mut impl Write) -> io::Result<RawMode> {
        terminal::enable_raw_mode()?;
        let guard = RawMode;
        execute!(out, cursor::Hide)?;
        Ok(guard)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), cursor::Show);
        let _ = terminal::disable_raw_mode();
    }
}
