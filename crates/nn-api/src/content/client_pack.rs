//! `GET /api/servers/{id}/mods/pack`: the server's mods as a `.mrpack` for
//! players. Mods Modrinth knows are listed for the launcher to download; the
//! rest are put inside the file. Server-only mods are left out.
//!
//! With `?format=zip` it's a plain zip of the jars instead, for players to
//! drop into their `mods` folder.

use std::collections::HashMap;
use std::io::{Seek, SeekFrom};

use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use connectrpc::ConnectError;
use http::{HeaderMap, HeaderName, HeaderValue};
use nn_catalog::client_pack::{LinkedMod, PackInfo, PackWriter};
use nn_files::RelPath;
use nn_node::{FileReader, Folder};
use nn_store::Server;

use crate::AppState;
use crate::content::catalog_error;
use crate::files::{file_error, open};
use crate::files_http::{authorize, stream_file};
use crate::middleware::CurrentUser;
use crate::rpc::mods::{mod_entries, mod_loader, mods_dir};

/// Most bytes of jars put inside one pack.
const MAX_BUNDLED: u64 = 1024 * 1024 * 1024;
/// Largest single jar put inside a pack.
const MAX_JAR: u64 = 256 * 1024 * 1024;

#[derive(Default, serde::Deserialize)]
pub(crate) struct PackQuery {
    #[serde(default)]
    format: String,
}

/// What went into a pack, for the page to tell the admin.
#[derive(Default, serde::Serialize)]
struct Summary {
    linked: usize,
    bundled: usize,
    server_only: usize,
}

pub(crate) async fn download(
    State(state): State<AppState>,
    user: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    Query(query): Query<PackQuery>,
) -> Response {
    if let Err(e) = authorize(user) {
        return e.into_response();
    }
    match build(&state, &id, query.format == "zip").await {
        Ok((file, name, summary)) => {
            let mut response = stream_file(file, &name, &HeaderMap::new()).await;
            if let Ok(v) =
                HeaderValue::from_str(&serde_json::to_string(&summary).unwrap_or_default())
            {
                response
                    .headers_mut()
                    .insert(HeaderName::from_static("x-modpack-summary"), v);
            }
            response
        }
        Err(e) => e.into_response(),
    }
}

async fn build(
    state: &AppState,
    id: &str,
    plain: bool,
) -> Result<(FileReader, String, Summary), ConnectError> {
    let (server, files) = open(state, id).await?;
    if server.modpack_json.is_some() {
        return Err(ConnectError::failed_precondition(
            "This server runs a published modpack; players can install that one.",
        ));
    }
    let loader = mod_loader(&server)
        .filter(|l| !l.is_empty())
        .ok_or_else(|| {
            ConnectError::failed_precondition(format!("{} doesn't run mods", server.name))
        })?;
    // A plain zip says nothing about versions, so there's none to look up.
    let target = if plain {
        None
    } else {
        Some(versions(state, &server, &loader).await?)
    };

    // Turned-off mods aren't loaded by the server, so players don't need them.
    let mut jars = Vec::new();
    for entry in mod_entries(&files).await.map_err(file_error)? {
        if !entry.name.ends_with(".jar") {
            continue;
        }
        let path = mods_dir().join(&entry.name).map_err(file_error)?;
        let sha1 = files.sha1(&path).await.map_err(file_error)?;
        jars.push((entry.name, path, sha1));
    }
    if jars.is_empty() {
        return Err(ConnectError::failed_precondition(
            "There are no mods turned on to put in a modpack.",
        ));
    }

    let catalog = &state.content.catalog;
    let sha1s: Vec<String> = jars.iter().map(|(_, _, h)| h.clone()).collect();
    let known = catalog
        .modrinth_identify(&sha1s)
        .await
        .map_err(catalog_error)?;
    let mut projects: Vec<String> = known.values().map(|v| v.project_id.clone()).collect();
    projects.sort();
    projects.dedup();
    let server_only = catalog
        .modrinth_server_only(&projects)
        .await
        .map_err(catalog_error)?;
    let links: HashMap<&str, LinkedMod> = jars
        .iter()
        .filter_map(|(name, _, sha1)| {
            if plain {
                return None;
            }
            let file = known
                .get(sha1)?
                .files
                .iter()
                .find(|f| f.sha1.as_deref() == Some(sha1.as_str()))?;
            let link = LinkedMod {
                filename: name.clone(),
                url: file.url.clone()?,
                size: file.size,
                sha1: sha1.clone(),
                sha512: file.sha512.clone()?,
            };
            Some((sha1.as_str(), link))
        })
        .collect();

    // Under the data folder: the container image has no /tmp.
    let dir = state.content.cache_dir();
    tokio::fs::create_dir_all(&dir).await.map_err(io_error)?;
    let out = tempfile::tempfile_in(dir).map_err(io_error)?;
    let mut pack = if plain {
        PackWriter::plain(out)
    } else {
        PackWriter::new(out)
    };
    let mut summary = Summary::default();
    let mut bundled_bytes = 0;
    for (name, path, sha1) in &jars {
        if known
            .get(sha1)
            .is_some_and(|v| server_only.contains(&v.project_id))
        {
            summary.server_only += 1;
        } else if let Some(link) = links.get(sha1.as_str()) {
            pack.link(link);
            summary.linked += 1;
        } else if runs_only_on_servers(&files, path).await {
            summary.server_only += 1;
        } else {
            let data = files.read(path, MAX_JAR).await.map_err(file_error)?.data;
            bundled_bytes += data.len() as u64;
            if bundled_bytes > MAX_BUNDLED {
                return Err(ConnectError::failed_precondition(
                    "The mods are over 1 GB together, too large to put in one file.",
                ));
            }
            let name = name.clone();
            pack = tokio::task::spawn_blocking(move || pack.bundle(&name, &data).map(|()| pack))
                .await
                .map_err(|e| ConnectError::internal(e.to_string()))?
                .map_err(io_error)?;
            summary.bundled += 1;
        }
    }

    let mut out = match &target {
        None => pack.close(),
        Some((minecraft, loader_version)) => {
            let version = jiff::Timestamp::now().strftime("%Y-%m-%d").to_string();
            pack.finish(&PackInfo {
                name: &server.name,
                version: &version,
                minecraft,
                loader: &loader,
                loader_version,
            })
        }
    }
    .map_err(io_error)?;
    let size = out.seek(SeekFrom::End(0)).map_err(io_error)?;
    out.rewind().map_err(io_error)?;
    let extension = if plain { "zip" } else { "mrpack" };
    let name = format!("{}-mods.{extension}", server.slug);
    Ok((FileReader::local(out, size), name, summary))
}

/// The exact Minecraft and loader versions players need: the server's own,
/// with "latest" looked up.
async fn versions(
    state: &AppState,
    server: &Server,
    loader: &str,
) -> Result<(String, String), ConnectError> {
    let catalog = &state.content.catalog;
    let mut minecraft = server.mc_version.clone();
    if !minecraft.starts_with(|c: char| c.is_ascii_digit()) {
        minecraft = catalog
            .mc_versions(loader, false)
            .await
            .map_err(catalog_error)?
            .into_iter()
            .next()
            .ok_or_else(|| ConnectError::unavailable("couldn't find the newest Minecraft version"))?
            .id;
    }
    if let Some(pinned) = server
        .loader_version
        .as_deref()
        .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
    {
        return Ok((minecraft, pinned.to_owned()));
    }
    let builds = catalog
        .loader_versions(loader, &minecraft)
        .await
        .map_err(catalog_error)?;
    let build = builds
        .iter()
        .find(|v| v.recommended)
        .or_else(|| builds.first())
        .ok_or_else(|| {
            ConnectError::failed_precondition(format!(
                "couldn't find a {loader} version for Minecraft {minecraft}"
            ))
        })?;
    Ok((minecraft, build.version.clone()))
}

async fn runs_only_on_servers(files: &Folder, path: &RelPath) -> bool {
    files
        .mod_info(path)
        .await
        .ok()
        .flatten()
        .is_some_and(|i| i.environment.as_deref() == Some("server"))
}

fn io_error(e: std::io::Error) -> ConnectError {
    ConnectError::internal(format!("couldn't write the modpack: {e}"))
}
