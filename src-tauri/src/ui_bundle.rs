//! Read the installed UI once before creating any webviews. Never resolve a URL on disk.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{borrow::Cow, collections::BTreeMap, fs};
use tauri::utils::assets::{AssetKey, AssetsIter, CspHash};

#[derive(serde::Deserialize)]
struct Bundle {
    schema: u32,
    version: String,
    files: BTreeMap<String, String>,
}
struct Ui(BTreeMap<String, Vec<u8>>);

impl<R: tauri::Runtime> tauri::Assets<R> for Ui {
    fn get(&self, key: &AssetKey) -> Option<Cow<'_, [u8]>> {
        self.0
            .get(key.as_ref())
            .map(|v| Cow::Borrowed(v.as_slice()))
    }
    fn iter(&self) -> Box<AssetsIter<'_>> {
        Box::new(
            self.0
                .iter()
                .map(|(k, v)| (Cow::Borrowed(k.as_str()), Cow::Borrowed(v.as_slice()))),
        )
    }
    fn csp_hashes(&self, _: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
        Box::new(std::iter::empty())
    }
}

pub fn load<R: tauri::Runtime>(context: &mut tauri::Context<R>) -> Option<()> {
    let path = super::install_root()?.join("Glebus.ui");
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > 32 * 1024 * 1024 {
        return None;
    }
    let bundle: Bundle = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    if bundle.schema != 1 {
        return None;
    }
    let version = bundle.version.parse().ok()?;
    let mut files = BTreeMap::new();
    for (name, encoded) in bundle.files {
        files.insert(name, STANDARD.decode(encoded).ok()?);
    }
    for key in ["/hub.html", "/chat.html", "/overlay.html"] {
        if files.get(key)?.is_empty() {
            return None;
        }
    }
    context.package_info_mut().version = version;
    context.set_assets(Box::new(Ui(files)));
    Some(())
}
