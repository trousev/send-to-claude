//! X11 GUI for send-to-claude: fullscreen selection overlay + form window.

mod form;
mod gfx;
mod keys;
mod keysym_cyrillic;
mod selection;
mod updater;
mod x11;

use std::path::PathBuf;

use send_to_claude::image::{crop_rect, load_png};
use send_to_claude::screenshot::capture_screen;

use crate::ui::gfx::Fonts;
use crate::ui::x11::X11;

pub struct UiOptions {
    /// Use this PNG instead of the live screen capture.
    pub screenshot: Option<PathBuf>,
    /// Skip interactive selection and crop this source-image rectangle.
    pub select: Option<(i32, i32, u32, u32)>,
    /// Config path (from `--config` or the default XDG path).
    pub config: PathBuf,
}

/// Run the GUI. Returns the process exit code.
pub fn run(opts: UiOptions) -> Result<i32, String> {
    let source = match &opts.screenshot {
        Some(path) => load_png(path)?,
        None => capture_screen()?,
    };
    if source.width == 0 || source.height == 0 {
        return Err("screenshot is empty".into());
    }
    let fonts = Fonts::load()?;
    let x11 = X11::connect()?;
    let cursors = x11.create_cursors();

    let (cropped, backdrop) = match opts.select {
        Some((x, y, w, h)) => {
            let c = crop_rect(&source, x, y, w, h);
            if c.width == 0 || c.height == 0 {
                return Err(format!(
                    "selection {x},{y},{w},{h} does not intersect the {}x{} image",
                    source.width, source.height
                ));
            }
            (c, None)
        }
        None => match selection::run_overlay(&x11, &source, &fonts, &cursors)? {
            (selection::SelectionOutcome::Selected(c), backdrop) => (c, backdrop),
            (selection::SelectionOutcome::Cancelled, _) => return Ok(0),
        },
    };

    match form::run_form(&x11, &fonts, cropped, &opts.config, &cursors, backdrop)? {
        form::FormOutcome::Launched => Ok(0),
        form::FormOutcome::Cancelled => Ok(0),
    }
}
