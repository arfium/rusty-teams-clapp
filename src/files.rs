//! `teams files`: what rusty-teams' engine does with files — shared file cards, inline images,
//! a channel's Files library (core `library.rs`, `download.rs`) and the cloud file picker.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use graph::DriveFolder;
use serde_json::{Value, json};
use teams_core::LibraryFile;

use crate::cli::Files;
use crate::connect::{self, Engine};
use crate::home::Home;
use crate::out::{Failure, Outcome, time_opt};
use crate::target;

pub async fn run(command: Files, home: &Home) -> Outcome {
    let engine = connect::engine(home).await?;
    match command {
        Files::List {
            conversation,
            scan,
            cached,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            if !cached.cached {
                engine.fetch_newer(&target.id).await?;
            }
            let mut found = Vec::new();
            for record in engine.store().messages(&target.id, None, scan)?.iter().rev() {
                for file in teams_core::files(record) {
                    found.push(json!({
                        "name": file.name,
                        "kind": format!("{:?}", file.kind).to_lowercase(),
                        "type": file.content_type,
                        "size": file.size,
                        "url": file.open_url,
                        "message_id": record.message_id,
                        "sender": record.sender_name,
                        "time": crate::out::time(record.created_at),
                    }));
                }
                for image in teams_core::images(record) {
                    found.push(json!({
                        "image_id": image.id,
                        "kind": "image",
                        "alt": image.alt,
                        "message_id": record.message_id,
                        "sender": record.sender_name,
                        "time": crate::out::time(record.created_at),
                    }));
                }
            }
            Ok(json!({"conversation": target.json(), "files": found}))
        }
        Files::Download { url, out } => download(&engine, &url, &out).await,
        Files::Image {
            conversation,
            message_id,
            image_id,
            out,
        } => {
            let target = target::resolve(&engine, &conversation).await?;
            let record = match engine
                .store()
                .messages_by_id(&target.id, std::slice::from_ref(&message_id))?
                .remove(&message_id)
            {
                Some(record) => record,
                None => engine
                    .refresh_message(&target.id, &message_id)
                    .await?
                    .ok_or_else(|| Failure::failed(format!("no message {message_id}")))?,
            };
            let image = teams_core::images(&record)
                .into_iter()
                .find(|image| image.id == image_id)
                .ok_or_else(|| Failure::usage(format!("message {message_id} has no image {image_id}")))?;
            let path = match engine.image_path(&image) {
                Some(path) if path.exists() => path,
                _ => engine
                    .fetch_image(&image)
                    .await?
                    .ok_or_else(|| Failure::failed("Teams returned no picture for this image"))?,
            };
            let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("img").to_owned();
            let name = format!("{}.{extension}", sanitize(&image_id));
            let destination = destination(&out, &name);
            std::fs::copy(&path, &destination)?;
            Ok(json!({"saved": destination.display().to_string(), "alt": image.alt}))
        }
        Files::Library { channel, folder } => {
            let target = target::resolve(&engine, &channel).await?;
            let (folder, root) = library_folder(&engine, &target.id, folder.as_deref()).await?;
            let entries: Vec<Value> = engine.library_children(&folder).await?.into_iter().map(entry).collect();
            Ok(json!({
                "channel": target.json(),
                "folder": format!("{}:{}", folder.drive_id, folder.item_id),
                "root": root,
                "entries": entries,
            }))
        }
        Files::Upload { channel, path, folder } => {
            let target = target::resolve(&engine, &channel).await?;
            let (folder, _) = library_folder(&engine, &target.id, folder.as_deref()).await?;
            let bytes = std::fs::read(&path)?;
            let name = file_name(&path)?;
            let uploaded = engine.upload_to_library(&folder, &name, &bytes, |_| {}).await?;
            Ok(json!({
                "uploaded": uploaded.name,
                "drive_id": uploaded.drive_id,
                "item_id": uploaded.item_id,
                "url": uploaded.web_url,
            }))
        }
        Files::Mkdir { channel, name, folder } => {
            let target = target::resolve(&engine, &channel).await?;
            let (folder, _) = library_folder(&engine, &target.id, folder.as_deref()).await?;
            let created = engine.create_library_folder(&folder, &name).await?;
            Ok(entry(created))
        }
        Files::Recent => {
            let files: Vec<Value> = engine.recent_cloud_files().await?.into_iter().map(cloud_file).collect();
            Ok(json!({"files": files}))
        }
        Files::Browse { site, folder } => {
            let folder = match folder.as_deref() {
                Some(item) => {
                    let (drive_id, item_id) =
                        parse_item(item).ok_or_else(|| Failure::usage(format!("--folder {item:?}: use drive_id:item_id")))?;
                    DriveFolder { drive_id, item_id }
                }
                None => engine.picker_root(site.as_deref()).await?,
            };
            let entries: Vec<Value> = engine.picker_folder(&folder).await?.into_iter().map(entry).collect();
            Ok(json!({"folder": format!("{}:{}", folder.drive_id, folder.item_id), "entries": entries}))
        }
        Files::Shared => {
            let entries: Vec<Value> = engine.picker_shared().await?.into_iter().map(entry).collect();
            Ok(json!({"shared": entries}))
        }
        Files::Sites => {
            let sites: Vec<Value> = engine
                .picker_sites()
                .await?
                .into_iter()
                .map(|site| json!({"id": site.id, "name": site.name}))
                .collect();
            Ok(json!({"sites": sites}))
        }
        Files::Search { query } => {
            let session = chatsvc::substrate_search::SearchSession::new();
            let files: Vec<Value> = engine
                .search_cloud_files(&session, &query)
                .await?
                .into_iter()
                .map(cloud_file)
                .collect();
            Ok(json!({"files": files}))
        }
    }
}

fn cloud_file(file: graph::CloudFile) -> Value {
    json!({
        "name": file.name,
        "size": file.size,
        "url": file.web_url,
        "item": file.drive_id.zip(file.item_id).map(|(drive, item)| format!("{drive}:{item}")),
        "last_opened": time_opt(file.last_opened),
    })
}

fn entry(entry: graph::DriveEntry) -> Value {
    json!({
        "name": entry.name,
        "folder": entry.child_count.is_some(),
        "children": entry.child_count,
        "size": entry.size,
        "item": format!("{}:{}", entry.drive_id, entry.id),
        "url": entry.web_url,
        "modified_at": time_opt(entry.modified_at),
        "modified_by": entry.modified_by,
    })
}

fn parse_item(item: &str) -> Option<(String, String)> {
    if item.contains("://") {
        return None;
    }
    let (drive, id) = item.split_once(':')?;
    (!drive.is_empty() && !id.is_empty()).then(|| (drive.to_owned(), id.to_owned()))
}

async fn library_folder(
    engine: &Engine,
    channel_id: &str,
    folder: Option<&str>,
) -> Result<(DriveFolder, Value), Failure> {
    let root = engine.channel_library_root(channel_id).await?;
    let root_json = json!({"item": format!("{}:{}", root.drive_id, root.id), "url": root.web_url});
    let folder = match folder {
        Some(item) => {
            let (drive_id, item_id) =
                parse_item(item).ok_or_else(|| Failure::usage(format!("--folder {item:?}: use drive_id:item_id")))?;
            DriveFolder { drive_id, item_id }
        }
        None => DriveFolder {
            drive_id: root.drive_id,
            item_id: root.id,
        },
    };
    Ok((folder, root_json))
}

fn file_name(path: &Path) -> Result<String, Failure> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| Failure::usage(format!("{} names no file", path.display())))
}

fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|character| if character.is_alphanumeric() || "._- ".contains(character) { character } else { '_' })
        .collect();
    let cleaned = cleaned.trim_matches(['.', ' ']).to_owned();
    if cleaned.is_empty() { "file".to_owned() } else { cleaned }
}

/// A folder keeps the file's own name; anything else is the file's path.
fn destination(out: &Path, name: &str) -> PathBuf {
    if out.is_dir() { out.join(sanitize(name)) } else { out.to_path_buf() }
}

async fn download(engine: &Engine, url: &str, out: &Path) -> Outcome {
    let partial = if out.is_dir() {
        out.join(format!(".teams-download-{}", std::process::id()))
    } else {
        out.with_extension("part")
    };
    let mut file = std::fs::File::create(&partial)?;
    let write = |chunk: &[u8]| file.write_all(chunk);
    let shared = match parse_item(url) {
        Some((drive_id, item_id)) => {
            let library = LibraryFile {
                drive_id,
                item_id,
                name: String::new(),
                size: 0,
                cached_url: None,
            };
            engine.download_library_file(&library, write, |_| {}).await
        }
        None => engine.download_file(url, write, |_| {}).await,
    };
    let shared = match shared {
        Ok(shared) => shared,
        Err(error) => {
            let _ = std::fs::remove_file(&partial);
            return Err(error.into());
        }
    };
    let destination = destination(out, &shared.name);
    std::fs::rename(&partial, &destination)?;
    Ok(json!({"saved": destination.display().to_string(), "name": shared.name, "size": shared.size}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_is_drive_and_id_and_a_url_is_not_an_item() {
        assert_eq!(parse_item("b!abc:01XYZ"), Some(("b!abc".into(), "01XYZ".into())));
        assert_eq!(parse_item("https://x.sharepoint.com/a:b"), None);
        assert_eq!(parse_item(":x"), None);
    }

    #[test]
    fn a_file_name_cannot_climb_out_of_the_folder() {
        assert_eq!(sanitize("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(sanitize("report 2026.pdf"), "report 2026.pdf");
        assert_eq!(sanitize(".."), "file");
    }
}
