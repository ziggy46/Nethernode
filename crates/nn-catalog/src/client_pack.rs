//! A modpack for players, in Modrinth's `.mrpack` format: a zip holding
//! `modrinth.index.json` (files to download) and `overrides/` (files copied
//! as they are). Or a plain zip of jars, to drop into a `mods` folder.

use std::io::{Seek, Write};

use serde_json::{Map, Value, json};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

/// A mod the player's launcher downloads from Modrinth.
#[derive(Debug, Clone)]
pub struct LinkedMod {
    /// File name in `mods/`.
    pub filename: String,
    /// Where to download it.
    pub url: String,
    /// Bytes.
    pub size: u64,
    /// Hex SHA-1.
    pub sha1: String,
    /// Hex SHA-512.
    pub sha512: String,
}

/// What the pack is for.
#[derive(Debug, Clone)]
pub struct PackInfo<'a> {
    /// Shown by the launcher.
    pub name: &'a str,
    /// This export's version.
    pub version: &'a str,
    /// Minecraft version, like `1.21.4`.
    pub minecraft: &'a str,
    /// `fabric`, `quilt`, `forge`, or `neoforge`.
    pub loader: &'a str,
    /// The loader's version.
    pub loader_version: &'a str,
}

/// Writes an `.mrpack` as mods are added to it.
pub struct PackWriter<W: Write + Seek> {
    zip: zip::ZipWriter<W>,
    linked: Vec<Value>,
    /// The folder bundled jars go in.
    folder: &'static str,
}

impl<W: Write + Seek> PackWriter<W> {
    /// An empty pack written to `out`.
    pub fn new(out: W) -> Self {
        Self {
            zip: zip::ZipWriter::new(out),
            linked: Vec::new(),
            folder: "overrides/mods/",
        }
    }

    /// An empty plain zip: jars at the top level, closed with [`Self::close`].
    pub fn plain(out: W) -> Self {
        Self {
            folder: "",
            ..Self::new(out)
        }
    }

    /// Closes the zip without an index, returning what it was written to.
    pub fn close(self) -> std::io::Result<W> {
        Ok(self.zip.finish()?)
    }

    /// Lists a mod for the launcher to download.
    pub fn link(&mut self, m: &LinkedMod) {
        self.linked.push(json!({
            "path": format!("mods/{}", m.filename),
            "hashes": { "sha1": m.sha1, "sha512": m.sha512 },
            "env": { "client": "required", "server": "required" },
            "downloads": [m.url],
            "fileSize": m.size,
        }));
    }

    /// Puts a mod's jar inside the pack.
    pub fn bundle(&mut self, filename: &str, data: &[u8]) -> std::io::Result<()> {
        // Jars are already compressed.
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        self.zip
            .start_file(format!("{}{filename}", self.folder), options)?;
        self.zip.write_all(data)
    }

    /// Writes the index and closes the zip, returning what it was written to.
    pub fn finish(mut self, info: &PackInfo<'_>) -> std::io::Result<W> {
        let loader_key = match info.loader {
            "fabric" => "fabric-loader",
            "quilt" => "quilt-loader",
            other => other,
        };
        let mut dependencies = Map::new();
        dependencies.insert("minecraft".into(), info.minecraft.into());
        dependencies.insert(loader_key.into(), info.loader_version.into());
        let index = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "versionId": info.version,
            "name": info.name,
            "files": self.linked,
            "dependencies": dependencies,
        });
        self.zip
            .start_file("modrinth.index.json", SimpleFileOptions::default())?;
        self.zip.write_all(index.to_string().as_bytes())?;
        self.close()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use super::*;

    #[test]
    fn index_and_bundled_jars() {
        let mut pack = PackWriter::new(Cursor::new(Vec::new()));
        pack.link(&LinkedMod {
            filename: "a.jar".into(),
            url: "https://cdn.modrinth.com/a.jar".into(),
            size: 3,
            sha1: "11".into(),
            sha512: "22".into(),
        });
        pack.bundle("b.jar", b"jar").unwrap();
        let out = pack
            .finish(&PackInfo {
                name: "SMP",
                version: "1",
                minecraft: "1.21.4",
                loader: "fabric",
                loader_version: "0.16.0",
            })
            .unwrap();
        let mut zip = zip::ZipArchive::new(out).unwrap();
        let mut text = String::new();
        zip.by_name("modrinth.index.json")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        let index: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(index["files"][0]["path"], "mods/a.jar");
        assert_eq!(index["dependencies"]["fabric-loader"], "0.16.0");
        assert_eq!(index["dependencies"]["minecraft"], "1.21.4");
        assert!(zip.by_name("overrides/mods/b.jar").is_ok());
    }

    #[test]
    fn loader_keys_and_plain_zips() {
        for (loader, key) in [
            ("quilt", "quilt-loader"),
            ("forge", "forge"),
            ("neoforge", "neoforge"),
        ] {
            let out = PackWriter::new(Cursor::new(Vec::new()))
                .finish(&PackInfo {
                    name: "SMP",
                    version: "1",
                    minecraft: "1.21.1",
                    loader,
                    loader_version: "1.0",
                })
                .unwrap();
            let mut zip = zip::ZipArchive::new(out).unwrap();
            let index: Value =
                serde_json::from_reader(zip.by_name("modrinth.index.json").unwrap()).unwrap();
            assert_eq!(index["dependencies"][key], "1.0");
        }
        let mut plain = PackWriter::plain(Cursor::new(Vec::new()));
        plain.bundle("b.jar", b"jar").unwrap();
        let mut zip = zip::ZipArchive::new(plain.close().unwrap()).unwrap();
        assert_eq!(zip.len(), 1);
        assert!(zip.by_name("b.jar").is_ok());
    }
}
