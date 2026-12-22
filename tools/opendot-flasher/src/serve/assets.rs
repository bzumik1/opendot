use std::borrow::Cow;
use std::collections::HashMap;

pub struct Asset {
    pub path: String,
    pub bytes: Cow<'static, [u8]>,
    pub content_type: &'static str,
}

#[derive(Default)]
pub struct Assets {
    files: HashMap<String, Asset>,
}

impl Assets {
    pub fn new(list: Vec<Asset>) -> Self {
        Self {
            files: list
                .into_iter()
                .map(|asset| (asset.path.clone(), asset))
                .collect(),
        }
    }

    pub fn embedded() -> Option<Assets> {
        include!(concat!(env!("OUT_DIR"), "/assets.rs"))
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn get(&self, request_path: &str) -> Option<&Asset> {
        let relative = request_path.strip_prefix('/')?;
        let relative = if relative.is_empty() {
            "index.html"
        } else {
            relative
        };
        self.files.get(relative)
    }
}

pub const BUILD_HELP: &str = "The page of the installer is not built into this program. In a checkout of the repository run: cd web-flasher && npm ci && npm run build, then touch tools/opendot-flasher/build.rs and build the program again. The script tools/opendot-flasher/install.sh does all of this.";
