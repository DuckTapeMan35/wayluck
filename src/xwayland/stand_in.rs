use super::{
    door::Way,
    portal::{self, Shared},
    screencast::{Frame, Frames},
};
use smithay::reexports::x11rb::{
    connection::{Connection as _, RequestConnection as _},
    protocol::xproto::{ConnectionExt as _, CreateGCAux, Gcontext, ImageFormat, Pixmap, Window},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

pub struct StandIn {
    way: Way,
    x: Option<X>,
    screen: Option<Option<Screen>>,
}

struct Screen {
    shared: Shared,
    frames: Frames,
}

struct X {
    conn: RustConnection,
    root: Window,
    depth: u8,
    pixmap: Pixmap,
    gc: Gcontext,
    size: Option<(u16, u16)>,
}

impl StandIn {
    pub fn new(way: Way) -> Self {
        Self {
            way,
            x: None,
            screen: None,
        }
    }

    pub fn drawable(&mut self) -> Option<u32> {
        let screen = self.screen.get_or_insert_with(Screen::share).as_ref()?;
        if self.x.is_none() {
            self.x = X::connect(self.way);
        }
        let x = self.x.as_mut()?;
        let size = x.root_size()?;
        x.fill(size, &screen.image(size))?;
        Some(x.pixmap)
    }
}

impl Screen {
    fn share() -> Option<Screen> {
        let (shared, pipewire) = portal::share()?;
        let nodes = shared.streams.iter().map(|s| s.node).collect();
        let frames = Frames::start(pipewire, nodes)?;
        Some(Screen { shared, frames })
    }

    fn image(&self, (width, height): (u16, u16)) -> Vec<u8> {
        let mut image = vec![0; width as usize * height as usize * 4];
        let frames = self.frames.latest();
        for (stream, frame) in self.shared.streams.iter().zip(frames) {
            let Some(frame) = frame else {
                continue;
            };
            let at = stream.at.unwrap_or_default();
            let size = (stream.size).unwrap_or((frame.width as i32, frame.height as i32));
            draw(&mut image, width as i32, &frame, at, size);
        }
        image
    }
}

fn draw(image: &mut [u8], width: i32, frame: &Frame, at: (i32, i32), size: (i32, i32)) {
    let height = image.len() as i32 / (width * 4);
    let (fw, fh) = (frame.width as i64, frame.height as i64);
    for y in at.1.max(0)..(at.1 + size.1).min(height) {
        let fy = (y - at.1) as i64 * fh / size.1 as i64;
        for x in at.0.max(0)..(at.0 + size.0).min(width) {
            let fx = (x - at.0) as i64 * fw / size.0 as i64;
            let from = ((fy * fw + fx) * 4) as usize;
            let to = ((y * width + x) * 4) as usize;
            image[to..to + 4].copy_from_slice(&frame.pixels[from..from + 4]);
        }
    }
}

impl X {
    fn connect(way: Way) -> Option<X> {
        let conn = way.connect()?;
        let screen = conn.setup().roots.first()?;
        let (root, depth) = (screen.root, screen.root_depth);
        let (pixmap, gc) = (conn.generate_id().ok()?, conn.generate_id().ok()?);
        conn.create_gc(gc, root, &CreateGCAux::new()).ok()?;
        Some(X {
            conn,
            root,
            depth,
            pixmap,
            gc,
            size: None,
        })
    }

    fn root_size(&self) -> Option<(u16, u16)> {
        let root = self.conn.get_geometry(self.root).ok()?.reply().ok()?;
        (root.width > 0 && root.height > 0).then_some((root.width, root.height))
    }

    fn fill(&mut self, size: (u16, u16), image: &[u8]) -> Option<()> {
        let (width, height) = size;
        if self.size != Some(size) {
            if self.size.is_some() {
                self.conn.free_pixmap(self.pixmap).ok()?;
            }
            (self.conn)
                .create_pixmap(self.depth, self.pixmap, self.root, width, height)
                .ok()?;
            self.size = Some(size);
        }
        // In pieces, as many rows as fit in a request.
        let row = width as usize * 4;
        let rows = ((self.conn.maximum_request_bytes() - 32) / row).max(1);
        for (i, piece) in image.chunks(rows * row).enumerate() {
            let y = (i * rows) as i16;
            let format = ImageFormat::Z_PIXMAP;
            let piece_rows = (piece.len() / row) as u16;
            (self.conn)
                .put_image(
                    format,
                    self.pixmap,
                    self.gc,
                    width,
                    piece_rows,
                    0,
                    y,
                    0,
                    self.depth,
                    piece,
                )
                .ok()?;
        }
        // Once Xwayland has it all, what reads the pixmap next sees it.
        self.conn.sync().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        // 2x2: one pixel each of 1, 2, 3, 4.
        let pixels = [1, 2, 3, 4].iter().flat_map(|&p| [p; 4]).collect();
        Frame {
            width: 2,
            height: 2,
            pixels,
        }
    }

    fn pixels(image: &[u8]) -> Vec<u8> {
        image.chunks(4).map(|p| p[0]).collect()
    }

    #[test]
    fn a_frame_is_drawn_where_it_is() {
        let mut image = vec![0; 4 * 3 * 4];
        draw(&mut image, 4, &frame(), (1, 1), (2, 2));
        assert_eq!(pixels(&image), [0, 0, 0, 0, 0, 1, 2, 0, 0, 3, 4, 0]);
    }

    #[test]
    fn a_frame_is_stretched_to_its_size() {
        let mut image = vec![0; 4 * 2 * 4];
        draw(&mut image, 4, &frame(), (0, 0), (4, 2));
        assert_eq!(pixels(&image), [1, 1, 2, 2, 3, 3, 4, 4]);
    }

    #[test]
    fn what_falls_off_the_screen_isnt_drawn() {
        let mut image = vec![0; 2 * 2 * 4];
        draw(&mut image, 2, &frame(), (-1, 1), (2, 2));
        assert_eq!(pixels(&image), [0, 0, 2, 0]);
    }
}
