use ruffle_core::backend::ui::{
    DialogResultFuture, FileFilter, FontDefinition, FullscreenError, LanguageIdentifier,
    MouseCursor, MultiDialogResultFuture, UiBackend,
};
use ruffle_core::font::{FontFileData, FontQuery};
use ruffle_core::ttf_parser;
use std::cell::OnceCell;
use std::sync::{Arc, atomic::Ordering};
use url::Url;

use crate::Shared;

struct Face {
    data: Arc<Vec<u8>>,
    index: u32,
}

pub struct MobileUi {
    shared: Arc<Shared>,
    face: OnceCell<Option<Face>>,
}

impl MobileUi {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            face: OnceCell::new(),
        }
    }
}

// Resolve the selected face inside a .ttc. The app passes a system font URL
// from CoreText, never a movie-supplied path or a bundled copy of the font.
fn load_font(path: &str) -> Option<Face> {
    let data = std::fs::read(path).ok()?;
    let count = ttf_parser::fonts_in_collection(&data).unwrap_or(1);
    let index = (0..count)
        .find(|&i| {
            ttf_parser::Face::parse(&data, i).is_ok_and(|face| {
                face.names().into_iter().any(|n| {
                    n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME
                        && n.to_string().as_deref() == Some("PingFangSC-Regular")
                })
            })
        })
        .unwrap_or(0);
    Some(Face {
        data: Arc::new(data),
        index,
    })
}

impl UiBackend for MobileUi {
    fn mouse_visible(&self) -> bool {
        false
    }
    fn set_mouse_visible(&mut self, _: bool) {}
    fn set_mouse_cursor(&mut self, _: MouseCursor) {}
    fn clipboard_content(&mut self) -> String {
        String::new()
    }
    fn set_clipboard_content(&mut self, _: String) {}
    fn set_fullscreen(&mut self, _: bool) -> Result<(), FullscreenError> {
        Ok(())
    }
    fn display_root_movie_download_failed_message(&self, _: bool, _: String) {
        self.shared.state.store(-1, Ordering::Release);
    }
    fn message(&self, _: &str) {}
    fn display_unsupported_video(&self, _: Url) {}
    fn open_virtual_keyboard(&self) {
        self.shared.keyboard.store(2, Ordering::Release);
    }
    fn close_virtual_keyboard(&self) {
        self.shared.keyboard.store(3, Ordering::Release);
    }
    fn language(&self) -> LanguageIdentifier {
        "zh-CN".parse().unwrap_or_default()
    }
    fn load_device_font(&self, query: &FontQuery, register: &mut dyn FnMut(FontDefinition)) {
        let Some(path) = self.shared.font.get() else {
            return;
        };
        if let Some(face) = self.face.get_or_init(|| load_font(path)) {
            register(FontDefinition::FontFile {
                name: query.name.clone(),
                is_bold: query.is_bold,
                is_italic: query.is_italic,
                data: FontFileData::new_shared(face.data.clone()),
                index: face.index,
            });
        }
    }
    fn sort_device_fonts(
        &self,
        query: &FontQuery,
        _: &mut dyn FnMut(FontDefinition),
    ) -> Vec<FontQuery> {
        vec![query.clone()]
    }
    fn display_file_open_dialog(&mut self, _: Vec<FileFilter>) -> Option<DialogResultFuture> {
        None
    }
    fn display_file_open_dialog_multiple(
        &mut self,
        _: Vec<FileFilter>,
    ) -> Option<MultiDialogResultFuture> {
        None
    }
    fn display_file_save_dialog(&mut self, _: String, _: String) -> Option<DialogResultFuture> {
        None
    }
    fn close_file_dialog(&mut self) {}
}
