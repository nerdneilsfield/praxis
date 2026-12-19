//! The inline terminal: a block of rows at the bottom of the screen that this
//! program redraws, and the terminal's own scrollback above it.
//!
//! ratatui's `Viewport::Inline` has a height fixed at creation, and
//! `insert_before` does nothing for any other viewport. The bottom area here
//! changes height with every popup and every extra line of input, so this
//! type keeps the area itself and only borrows ratatui's `Buffer` diff and
//! `Backend::draw`.

use crossterm::{
    cursor::MoveTo,
    queue,
    style::{Attribute, Print, ResetColor, SetAttribute},
    terminal::{Clear, ClearType},
};
use ratatui::{
    backend::{Backend, CrosstermBackend},
    buffer::Buffer,
    layout::{Rect, Size},
};
use std::io::{self, Write};

pub struct Term<W: Write> {
    out: W,
    size: Size,
    area: Rect,
    prev: Buffer,
    curr: Buffer,
}

impl<W: Write> Term<W> {
    /// `top` is the row the cursor was on. The area starts empty there.
    pub fn new(writer: W, size: Size, top: u16) -> Self {
        let area = Rect::new(0, top.min(size.height.saturating_sub(1)), size.width, 0);
        Self {
            out: writer,
            size,
            area,
            prev: Buffer::empty(area),
            curr: Buffer::empty(area),
        }
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn writer(&mut self) -> &mut W {
        &mut self.out
    }

    /// Clear the bottom area so the next `draw` paints all of it.
    pub fn invalidate(&mut self) -> io::Result<()> {
        queue!(
            (&mut self.out),
            MoveTo(0, self.area.y),
            Clear(ClearType::FromCursorDown)
        )?;
        self.prev.resize(self.area);
        self.prev.reset();
        Ok(())
    }

    /// The terminal changed size and the history is left as it is.
    pub fn set_size(&mut self, size: Size) -> io::Result<()> {
        self.size = size;
        self.area.width = size.width;
        self.area.y = self
            .area
            .y
            .min(size.height.saturating_sub(self.area.height));
        self.area.height = self.area.height.min(size.height.saturating_sub(1));
        self.invalidate()
    }

    /// Erase the screen and the scrollback. The history is written again from
    /// the top by `insert`.
    pub fn clear_all(&mut self, size: Size) -> io::Result<()> {
        let writer = &mut self.out;
        queue!(
            writer,
            Print("\x1b[r"),
            Clear(ClearType::All),
            Clear(ClearType::Purge),
            MoveTo(0, 0)
        )?;
        self.size = size;
        self.area = Rect::new(0, 0, size.width, 0);
        self.prev.resize(self.area);
        self.prev.reset();
        Ok(())
    }

    /// Paint the bottom area, `height` rows tall, and flush.
    pub fn draw(&mut self, height: u16, render: impl FnOnce(&mut Buffer)) -> io::Result<()> {
        self.fit(height.clamp(1, self.size.height.saturating_sub(1).max(1)))?;
        self.curr.resize(self.area);
        self.curr.reset();
        render(&mut self.curr);
        CrosstermBackend::new(&mut self.out).draw(self.prev.diff(&self.curr).into_iter())?;
        std::mem::swap(&mut self.prev, &mut self.curr);
        self.out.flush()
    }

    fn fit(&mut self, height: u16) -> io::Result<()> {
        if height == self.area.height && self.area.width == self.size.width {
            return Ok(());
        }
        let bottom = self.area.y + height;
        if bottom > self.size.height {
            let overflow = bottom - self.size.height;
            let writer = &mut self.out;
            queue!(writer, MoveTo(0, self.size.height - 1))?;
            for _ in 0..overflow {
                queue!(writer, Print("\n"))?;
            }
            self.area.y -= overflow;
        }
        self.area.height = height;
        self.area.width = self.size.width;
        self.invalidate()
    }

    /// Write finished rows into the scrollback, above the bottom area. Rows
    /// first fill the blank space below the history, then push the history up.
    /// The bottom area is painted again by the next `draw`.
    pub fn insert(&mut self, rows: &Buffer) -> io::Result<()> {
        let width = usize::from(rows.area.width);
        let total = rows.area.height;
        let mut done = 0;
        while done < total {
            let room = self.size.height - self.area.height.min(self.size.height - 1);
            let count = (total - done).min(room.max(1));
            let writer = &mut self.out;
            queue!(writer, SetAttribute(Attribute::Reset), ResetColor)?;
            let shift = count.min(self.size.height - self.area.bottom());
            if shift > 0 {
                queue!(
                    writer,
                    MoveTo(0, self.area.y),
                    Clear(ClearType::FromCursorDown)
                )?;
                self.area.y += shift;
                self.prev.resize(self.area);
                self.prev.reset();
            }
            let scroll = count - shift;
            if scroll > 0 {
                queue!(
                    (&mut self.out),
                    Print(format!("\x1b[1;{}r", self.area.y)),
                    MoveTo(0, self.area.y - 1)
                )?;
                for _ in 0..scroll {
                    queue!((&mut self.out), Print("\n"))?;
                }
                queue!((&mut self.out), Print("\x1b[r"))?;
            }
            let from = usize::from(done) * width;
            let to = usize::from(done + count) * width;
            let chunk = Buffer {
                area: Rect::new(0, self.area.y - count, rows.area.width, count),
                content: rows.content[from..to].to_vec(),
            };
            CrosstermBackend::new(&mut self.out)
                .draw(Buffer::empty(chunk.area).diff(&chunk).into_iter())?;
            done += count;
        }
        Ok(())
    }

    /// Leave the screen with the cursor where the bottom area began, so the
    /// shell continues right below the conversation.
    pub fn finish(&mut self) -> io::Result<()> {
        queue!(
            (&mut self.out),
            MoveTo(0, self.area.y),
            Clear(ClearType::FromCursorDown),
            ResetColor
        )?;
        self.out.flush()
    }
}
