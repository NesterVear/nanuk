use std::cell::RefCell;

use gtk::gio;

use gtk::glib;
use gtk::glib::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct FileItem {
        pub name: RefCell<String>,
        pub uri: RefCell<String>,
        pub size_text: RefCell<String>,
        pub size_bytes: RefCell<i64>,
        pub modified: RefCell<String>,
        pub modified_ts: RefCell<i64>,
        pub perms: RefCell<String>,
        pub is_dir: RefCell<bool>,
        pub hidden: RefCell<bool>,
        pub is_image: RefCell<bool>,
        pub content_type: RefCell<String>,
        pub icon: RefCell<Option<gio::Icon>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FileItem {
        const NAME: &'static str = "NanukFilesItem";
        type Type = super::FileItem;
    }

    impl ObjectImpl for FileItem {}
}

glib::wrapper! {
    pub struct FileItem(ObjectSubclass<imp::FileItem>);
}

impl FileItem {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: &str,
        uri: &str,
        size_text: &str,
        size_bytes: i64,
        modified: &str,
        modified_ts: i64,
        perms: &str,
        is_dir: bool,
        hidden: bool,
        is_image: bool,
        content_type: &str,
        icon: Option<gio::Icon>,
    ) -> Self {
        let o: Self = glib::Object::new();
        let imp = o.imp();
        *imp.name.borrow_mut() = name.to_string();
        *imp.uri.borrow_mut() = uri.to_string();
        *imp.size_text.borrow_mut() = size_text.to_string();
        *imp.size_bytes.borrow_mut() = size_bytes;
        *imp.modified.borrow_mut() = modified.to_string();
        *imp.modified_ts.borrow_mut() = modified_ts;
        *imp.perms.borrow_mut() = perms.to_string();
        *imp.is_dir.borrow_mut() = is_dir;
        *imp.hidden.borrow_mut() = hidden;
        *imp.is_image.borrow_mut() = is_image;
        *imp.content_type.borrow_mut() = content_type.to_string();
        *imp.icon.borrow_mut() = icon;
        o
    }

    pub fn name(&self) -> String {
        self.imp().name.borrow().clone()
    }
    pub fn uri(&self) -> String {
        self.imp().uri.borrow().clone()
    }
    pub fn size_text(&self) -> String {
        self.imp().size_text.borrow().clone()
    }
    pub fn size_bytes(&self) -> i64 {
        *self.imp().size_bytes.borrow()
    }
    pub fn modified(&self) -> String {
        self.imp().modified.borrow().clone()
    }
    pub fn modified_ts(&self) -> i64 {
        *self.imp().modified_ts.borrow()
    }
    pub fn perms(&self) -> String {
        self.imp().perms.borrow().clone()
    }
    pub fn is_dir(&self) -> bool {
        *self.imp().is_dir.borrow()
    }
    pub fn is_hidden(&self) -> bool {
        *self.imp().hidden.borrow()
    }
    pub fn is_image(&self) -> bool {
        *self.imp().is_image.borrow()
    }
    pub fn content_type(&self) -> String {
        self.imp().content_type.borrow().clone()
    }
    pub fn icon(&self) -> Option<gio::Icon> {
        self.imp().icon.borrow().clone()
    }
}
