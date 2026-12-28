//! The asset library: moves files into `assets/YYYY/MM/`, generates thumbnails and
//! previews, writes a JSON sidecar next to each asset, records lineage, and propagates the
//! commercial-use flag from parents to children.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};
use image::DynamicImage;
use serde_json::{Value, json};

use crate::media;
use crate::models::{Asset, InputRef};
use crate::paths::Paths;
use crate::store::Store;
use crate::util::{new_asset_id, now, year_month};

pub struct Library {
    paths: Paths,
    store: Arc<Store>,
}

/// Everything known about a new asset besides the file itself.
#[derive(Debug, Clone, Default)]
pub struct Provenance {
    pub job_id: Option<String>,
    pub origin: String,
    pub prompt: Option<String>,
    pub seed: Option<i64>,
    pub engine: Option<String>,
    pub license: Option<String>,
    pub engine_commercial_ok: bool,
    pub parents: Vec<InputRef>,
    pub title: Option<String>,
    pub tags: Vec<String>,
    /// The main character in the image, when it was generated with characters.
    pub character_id: Option<String>,
    /// The project (draft) a render belongs to.
    pub project: Option<String>,
    pub meta: Value,
    /// Resolved job parameters, copied into the sidecar for reproducibility.
    pub params: Option<Value>,
}

impl Library {
    pub fn new(paths: Paths, store: Arc<Store>) -> Self {
        Self { paths, store }
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// Take ownership of `src` (moved, or copied if `copy`), and register it.
    pub fn ingest(&self, src: &Path, copy: bool, prov: Provenance) -> anyhow::Result<Asset> {
        let (kind, mime) = media::classify(src)
            .with_context(|| format!("unsupported file type: {}", src.display()))?;
        let sha256 = media::sha256_file(src)?;
        let id = new_asset_id();
        let created_at = now();
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
            .to_ascii_lowercase();
        let (year, month) = year_month(created_at);
        let dir = self.paths.assets().join(format!("{year:04}/{month:02}"));
        std::fs::create_dir_all(&dir)?;
        let dest = dir.join(format!("{id}.{ext}"));
        if copy {
            std::fs::copy(src, &dest)
                .with_context(|| format!("copying {} into the library", src.display()))?;
        } else if std::fs::rename(src, &dest).is_err() {
            // Different volume: fall back to copy + remove.
            std::fs::copy(src, &dest)?;
            std::fs::remove_file(src).ok();
        }

        let (mut width, mut height, mut thumb, mut preview) = (None, None, None, None);
        if kind == "image" {
            let img = media::decode(&dest)?;
            width = Some(img.width());
            height = Some(img.height());
            let t = self.paths.thumbs().join(format!("{id}.jpg"));
            media::write_jpeg_fit(&img, media::THUMB_MAX, 82, &t)?;
            let p = self.paths.previews().join(format!("{id}.jpg"));
            media::write_jpeg_fit(&img, media::PREVIEW_MAX, 85, &p)?;
            thumb = Some(path_str(&t));
            preview = Some(path_str(&p));
        }
        let mut duration_s = None;
        let mut video_meta = None;
        if kind == "video" {
            let info = crate::video::probe(&dest)?;
            width = Some(info.width);
            height = Some(info.height);
            duration_s = Some(info.duration_s);
            // A poster for the gallery grid, a contact sheet (frames across the clip) as the
            // preview, which is what Claude sees.
            let (poster, sheet, times) = crate::video::poster_and_sheet(&dest, &info)?;
            let t = self.paths.thumbs().join(format!("{id}.jpg"));
            media::write_jpeg_fit(&poster, media::THUMB_MAX, 82, &t)?;
            let p = self.paths.previews().join(format!("{id}.jpg"));
            media::write_jpeg_fit(&DynamicImage::ImageRgb8(sheet), media::PREVIEW_MAX, 85, &p)?;
            thumb = Some(path_str(&t));
            preview = Some(path_str(&p));
            video_meta = Some(json!({
                "fps": (info.fps * 1000.0).round() / 1000.0,
                "frames": info.frames,
                "codec": info.codec,
                "has_audio": info.has_audio,
                "preview": crate::video::sheet_note(&times),
            }));
        }

        let mut audio_meta = None;
        if kind == "audio" {
            let info = crate::audio::probe(&dest)?;
            duration_s = Some(info.duration_s);
            // A waveform for the gallery card and as the preview Claude sees.
            let t = self.paths.thumbs().join(format!("{id}.jpg"));
            let wave = crate::audio::waveform(&dest, media::THUMB_MAX, media::THUMB_MAX / 2)?;
            media::write_jpeg_fit(&wave, media::THUMB_MAX, 85, &t)?;
            let p = self.paths.previews().join(format!("{id}.jpg"));
            let wave = crate::audio::waveform(&dest, media::PREVIEW_MAX, media::PREVIEW_MAX / 4)?;
            media::write_jpeg_fit(&wave, media::PREVIEW_MAX, 85, &p)?;
            thumb = Some(path_str(&t));
            preview = Some(path_str(&p));
            let mut m = json!({
                "sample_rate": info.sample_rate,
                "channels": info.channels,
                "codec": info.codec,
                "preview": "waveform of the whole file, left to right",
            });
            if let Some((lufs, peak)) = crate::audio::loudness(&dest) {
                m["loudness_lufs"] = json!((lufs * 10.0).round() / 10.0);
                m["true_peak_db"] = json!((peak * 10.0).round() / 10.0);
            }
            audio_meta = Some(m);
        }

        let mut parents_ok = true;
        for p in &prov.parents {
            match self.store.get_asset(&p.asset_id)? {
                Some(parent) => parents_ok &= parent.commercial_ok,
                None => bail!("parent asset {} not found", p.asset_id),
            }
        }

        // What the job was for, when it named a project.
        let piece_of = match &prov.job_id {
            Some(job) => self.store.get_job(job)?.and_then(|j| {
                let named = j.request.get("project").and_then(Value::as_str);
                named.map(str::to_string)
            }),
            None => None,
        };

        let asset = Asset {
            id: id.clone(),
            kind: kind.into(),
            path: path_str(&dest),
            thumb,
            preview,
            sha256,
            mime: mime.into(),
            width,
            height,
            duration_s,
            job_id: prov.job_id.clone(),
            origin: prov.origin.clone(),
            prompt: prov.prompt.clone(),
            seed: prov.seed,
            engine: prov.engine.clone(),
            license: prov.license.clone(),
            commercial_ok: prov.engine_commercial_ok && parents_ok,
            title: prov.title.clone(),
            tags: prov.tags.clone(),
            rating: None,
            character_id: prov.character_id.clone(),
            project: prov.project.clone(),
            piece_of,
            meta: {
                let mut m = if prov.meta.is_null() {
                    json!({})
                } else {
                    prov.meta.clone()
                };
                if let (Some(vm), Some(obj)) = (video_meta.or(audio_meta), m.as_object_mut()) {
                    for (k, v) in vm.as_object().into_iter().flatten() {
                        obj.entry(k.clone()).or_insert(v.clone());
                    }
                }
                m
            },
            created_at,
            deleted_at: None,
        };
        self.write_sidecar(&dest, &asset, &prov)?;
        self.store.insert_asset(&asset, &prov.parents)?;
        Ok(asset)
    }

    /// Import a user file by absolute path. Identical content already in the library is
    /// returned as-is instead of duplicated.
    pub fn import(
        &self,
        path: &Path,
        title: Option<String>,
        tags: Vec<String>,
    ) -> anyhow::Result<Asset> {
        if !path.is_absolute() {
            bail!("import paths must be absolute: {}", path.display());
        }
        if !path.is_file() {
            bail!("no such file: {}", path.display());
        }
        let sha = media::sha256_file(path)?;
        if let Some(existing) = self.store.find_asset_by_sha(&sha)? {
            return Ok(existing);
        }
        self.ingest(
            path,
            true,
            Provenance {
                origin: "imported".into(),
                license: Some("user-provided".into()),
                engine_commercial_ok: true,
                title,
                tags,
                meta: json!({"source_path": path_str(path)}),
                ..Default::default()
            },
        )
    }

    /// Resolve an asset id or an absolute path (imported on the fly) to an asset id.
    pub fn resolve(&self, asset: &str) -> anyhow::Result<String> {
        if asset.starts_with("a_") {
            return match self.store.get_asset(asset)? {
                Some(a) if a.deleted_at.is_none() => Ok(a.id),
                Some(_) => bail!("asset {asset} was deleted"),
                None => bail!("asset {asset} not found"),
            };
        }
        let path = PathBuf::from(asset);
        Ok(self.import(&path, None, vec![])?.id)
    }

    /// The files that are one asset's alone: its media, sidecar, thumbnail and preview.
    /// Anything outside the Kinokiln home is left out, so it can never be removed.
    fn files(&self, asset: &Asset) -> Vec<PathBuf> {
        let media = PathBuf::from(&asset.path);
        let mut files = vec![media.with_extension("json"), media];
        files.extend(asset.thumb.iter().chain(&asset.preview).map(PathBuf::from));
        files.retain(|f| self.paths.is_within_home(f));
        files
    }

    /// Disk space an asset's files take.
    pub fn size_on_disk(&self, asset: &Asset) -> u64 {
        let size = |f: &PathBuf| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        self.files(asset).iter().map(size).sum()
    }

    /// Delete an asset's files (its row is the store's business). Returns the space freed.
    pub fn remove_files(&self, asset: &Asset) -> u64 {
        let mut freed = 0;
        for f in self.files(asset) {
            let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
            match std::fs::remove_file(&f) {
                Ok(()) => freed += size,
                Err(e) => tracing::warn!("could not delete {}: {e}", f.display()),
            }
        }
        freed
    }

    fn write_sidecar(&self, dest: &Path, asset: &Asset, prov: &Provenance) -> anyhow::Result<()> {
        let sidecar = dest.with_extension("json");
        let body = json!({
            "asset": asset,
            "parents": prov.parents,
            "params": prov.params,
        });
        std::fs::write(sidecar, serde_json::to_vec_pretty(&body)?)?;
        Ok(())
    }
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, RgbImage};

    fn lib() -> (tempfile::TempDir, Library) {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path(), crate::paths::repo_root());
        paths.ensure().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        (home, Library::new(paths, store))
    }

    fn png(dir: &Path, name: &str, shade: u8) -> PathBuf {
        let p = dir.join(name);
        DynamicImage::ImageRgb8(RgbImage::from_pixel(900, 600, image::Rgb([shade, 0, 0])))
            .save(&p)
            .unwrap();
        p
    }

    #[test]
    fn import_dedupes_and_makes_previews() {
        let (home, lib) = lib();
        let src = png(home.path(), "in.png", 10);
        let a = lib
            .import(&src, Some("t".into()), vec!["x".into()])
            .unwrap();
        assert!(src.exists(), "import must copy, not move");
        assert_eq!((a.width, a.height), (Some(900), Some(600)));
        assert!(Path::new(a.preview.as_ref().unwrap()).exists());
        assert!(Path::new(&a.path).with_extension("json").exists());
        let again = lib.import(&src, None, vec![]).unwrap();
        assert_eq!(a.id, again.id);
        assert!(lib.import(Path::new("relative.png"), None, vec![]).is_err());
    }

    #[test]
    fn removing_an_asset_takes_its_files_and_nothing_outside_the_home() {
        let (home, lib) = lib();
        let a = lib
            .import(&png(home.path(), "in.png", 10), None, vec![])
            .unwrap();
        let media = PathBuf::from(&a.path);
        let files = [
            media.clone(),
            media.with_extension("json"),
            PathBuf::from(a.thumb.as_ref().unwrap()),
            PathBuf::from(a.preview.as_ref().unwrap()),
        ];
        let on_disk: u64 = files.iter().map(|f| f.metadata().unwrap().len()).sum();
        assert_eq!(lib.size_on_disk(&a), on_disk);
        assert_eq!(lib.remove_files(&a), on_disk);
        assert!(files.iter().all(|f| !f.exists()));
        assert_eq!(lib.remove_files(&a), 0, "already gone");

        // A record that points outside the home (a hand-edited database, say) frees nothing.
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = png(elsewhere.path(), "mine.png", 30);
        let stray = Asset {
            path: path_str(&outside),
            thumb: None,
            preview: None,
            ..a
        };
        assert_eq!(lib.size_on_disk(&stray), 0);
        assert_eq!(lib.remove_files(&stray), 0);
        assert!(outside.exists());
    }

    #[test]
    fn noncommercial_flag_propagates_to_children() {
        let (home, lib) = lib();
        let nc = lib
            .ingest(
                &png(home.path(), "nc.png", 20),
                false,
                Provenance {
                    origin: "generated".into(),
                    engine_commercial_ok: false,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!nc.commercial_ok);
        let child = lib
            .ingest(
                &png(home.path(), "child.png", 30),
                false,
                Provenance {
                    origin: "generated".into(),
                    engine_commercial_ok: true,
                    parents: vec![InputRef {
                        asset_id: nc.id.clone(),
                        role: "init".into(),
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!child.commercial_ok);
        assert_eq!(lib.resolve(&child.id).unwrap(), child.id);
    }
}
