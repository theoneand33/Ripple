//! Drive file IDs are stable across renames. Only byte files in Ripple's own folder sync.
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Api, Google, TOKEN, field, percent_encode, response};
use crate::config::ShelfSynced;
use crate::sync::{FileCaps, FileStore, ShelfOutcome, free_name, savable, stamp};

const DRIVE: &str = "https://www.googleapis.com";
const FILES: &str = "/drive/v3/files";
const FOLDER: &str = "application/vnd.google-apps.folder";
const CHUNK: u64 = 4 * 1024 * 1024;

impl FileStore for Google {
    fn file_caps(&self) -> FileCaps { FileCaps { duplicate_names: true, trash: true } }

    fn files(&self, files: &[PathBuf], base: &[ShelfSynced], cache: &Path) -> ShelfOutcome {
        Api::new(self, DRIVE, TOKEN).files(files, base, cache)
    }
}

fn file_path(id: &str) -> String { format!("{FILES}/{}", percent_encode(id)) }

impl Api<'_> {
    fn folder(&self) -> Result<String, String> {
        let id = &self.account.folder;
        if !id.is_empty() {
            let url = format!("{}{}?fields=id,trashed,mimeType", self.base, file_path(id));
            let mut res = self.request("GET", &url, &[], &[])?;
            // A legacy folder may belong to another client. Other 403s (policy,
            // quota, or an unreadable error) must never trigger folder creation.
            let rediscover = !self.account.folder_verified && match res.status().as_u16() {
                404 => true,
                403 => serde_json::from_reader::<_, Value>(res.body_mut().as_reader().take(64 << 10))
                    .is_ok_and(|v| v["error"]["errors"][0]["reason"] == "appNotAuthorizedToFile"),
                _ => false,
            };
            if !rediscover {
                let folder = response(res)?;
                if folder["trashed"] != false || folder["mimeType"] != FOLDER {
                    return Err("Restore the Ripple Shelf folder in Google Drive".into())
                }
                return Ok(id.clone())
            }
        }
        // Find the same folder on another device, even if it was renamed.
        let query = format!("trashed = false and mimeType = '{FOLDER}' and appProperties has {{ key='ripple' and value='shelf' }}");
        let folders = self.pages(&format!("{FILES}?q={}&fields=nextPageToken,files(id)&orderBy=createdTime", percent_encode(&query)), "files")?;
        if let Some(folder) = folders.first() { return Ok(field(folder, "id")?.into()) }
        let folder = self.json("POST", FILES, &json!({"name":"Ripple Shelf","mimeType":FOLDER,"appProperties":{"ripple":"shelf"}}), None)?;
        Ok(field(&folder, "id")?.into())
    }

    pub(super) fn files(&self, files: &[PathBuf], base: &[ShelfSynced], cache: &Path) -> ShelfOutcome {
        let mut out = ShelfOutcome::default();
        out.error = self.sync_files(files, base, cache, &mut out).err();
        out
    }

    fn sync_files(&self, files: &[PathBuf], base: &[ShelfSynced], cache: &Path, out: &mut ShelfOutcome) -> Result<(), String> {
        let folder = self.folder()?;
        // IDs missing from a replacement folder are not remote deletions.
        let base = if folder == self.account.folder { base } else { &[] };
        let query = format!("'{}' in parents and trashed = false", folder.replace('\\', "\\\\").replace('\'', "\\'"));
        let path = format!("{FILES}?q={}&fields=nextPageToken,incompleteSearch,files(id,name,size,modifiedTime,md5Checksum,mimeType)&pageSize=1000", percent_encode(&query));
        let mut entries = self.pages(&path, "files")?;
        entries.retain(|v| !v["mimeType"].as_str().is_some_and(|t| t.starts_with("application/vnd.google-apps.")));
        for file in &entries {
            for key in ["id", "name", "md5Checksum"] { field(file, key)?; }
        }
        out.folder_id = Some(folder.clone());
        // Keep the old record for any files not reached if the connection fails.
        let synced = out.synced.insert(base.to_vec());
        for old in base {
            let remote = entries.iter().find(|v| v["id"] == old.id);
            if !files.contains(&old.path) {
                if remote.is_some() { self.json("PATCH", &file_path(&old.id), &json!({"trashed":true}), None)?; }
                synced.retain(|s| s.id != old.id);
                continue
            }
            let Some(remote) = remote else { out.gone.push(old.path.clone()); continue };
            let Some(now) = stamp(&old.path) else { out.unsynced.push(old.path.clone()); continue };
            let name = field(remote, "name")?;
            let hash = field(remote, "md5Checksum")?;
            let record = synced.iter_mut().find(|s| s.id == old.id).ok_or("Missing Drive file record")?;
            record.remote = name.into();
            if now != (old.size, old.modified) {
                // Local edits win simultaneous changes, as for WebDAV.
                let saved = self.upload(&old.path, now.0, Some(&old.id), &Value::Object(Default::default()))?;
                record.etag = field(&saved, "md5Checksum")?.into();
                (record.size, record.modified) = now;
            } else if hash != old.etag {
                self.download(remote, &old.path)?;
                (record.size, record.modified) = stamp(&old.path).ok_or("Missing Drive download")?;
                record.etag = hash.into();
            }
        }
        // A removed record can already be in the trash. Only unpaired IDs are
        // candidates for adoption or download, even if a replacement has identical bytes.
        entries.retain(|entry| !base.iter().any(|s| entry["id"] == s.id));
        for path in files.iter().filter(|p| !base.iter().any(|s| &s.path == *p)) {
            let (Some((size, modified)), Some(name)) = (stamp(path), path.file_name().and_then(|n| n.to_str())) else {
                out.unsynced.push(path.clone());
                continue
            };
            // Reconnecting or losing a POST response leaves an unclaimed file. Pair it only
            // if the bytes agree, and never let two Shelf entries claim the same Drive ID.
            let mut existing = None;
            for entry in &entries {
                if entry["name"] != name || entry["size"] != size.to_string() || synced.iter().any(|s| entry["id"] == s.id) { continue }
                let mut res = self.media(entry)?;
                let local = File::open(path).map_err(|e| e.to_string())?;
                if crate::sync::same_bytes(res.body_mut().as_reader(), local) {
                    existing = Some(entry.clone());
                    break
                }
            }
            let saved = match existing {
                Some(entry) => entry,
                None => self.upload(path, size, None, &json!({"name":name,"parents":[folder]}))?,
            };
            synced.push(ShelfSynced { id: field(&saved, "id")?.into(), remote: name.into(), path: path.clone(),
                size, modified, etag: field(&saved, "md5Checksum")?.into() });
        }
        for remote in entries {
            let id = field(&remote, "id")?;
            if synced.iter().any(|s| s.id == id) { continue }
            let name = field(&remote, "name")?;
            if !savable(name) { continue }
            let path = cache.join(free_name(name, |n| cache.join(n).symlink_metadata().is_ok()));
            self.download(&remote, &path)?;
            let (size, modified) = stamp(&path).ok_or("Missing Drive download")?;
            synced.push(ShelfSynced { id: id.into(), remote: name.into(), path: path.clone(),
                size, modified, etag: field(&remote, "md5Checksum")?.into() });
            out.downloaded.push(path);
        }
        Ok(())
    }

    fn media(&self, remote: &Value) -> Result<ureq::http::Response<ureq::Body>, String> {
        let url = format!("{}{}?alt=media", self.base, file_path(field(remote, "id")?));
        let res = self.request("GET", &url, &[], &[])?;
        if !res.status().is_success() { return Err(format!("Google Drive download failed ({})", res.status())) }
        Ok(res)
    }

    fn download(&self, remote: &Value, path: &Path) -> Result<(), String> {
        let mut res = self.media(remote)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        let part = dir.join(format!(".ripple-{:x}.part", u128::from_le_bytes(crate::url::random_bytes()?)));
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut file = File::create_new(&part).map_err(|e| e.to_string())?;
        let result = std::io::copy(&mut res.body_mut().as_reader(), &mut file).and_then(|n| {
            drop(file);
            if remote["size"].as_str().and_then(|v| v.parse::<u64>().ok()).is_some_and(|size| size != n) {
                return Err(std::io::Error::other("Incomplete Google Drive download"))
            }
            fs::rename(&part, path)
        });
        if result.is_err() { let _ = fs::remove_file(part); }
        result.map_err(|e| e.to_string())
    }

    fn upload(&self, path: &Path, size: u64, id: Option<&str>, metadata: &Value) -> Result<Value, String> {
        let (method, resource) = match id { Some(id) => ("PATCH", file_path(id)), None => ("POST", FILES.into()) };
        let url = format!("{}/upload{resource}?fields=id,md5Checksum&uploadType=", self.base);
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        if size <= 5 * 1024 * 1024 {
            let boundary = format!("ripple-{:x}", u128::from_le_bytes(crate::url::random_bytes()?));
            let content = format!("multipart/related; boundary={boundary}");
            let mut data = format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
            let start = data.len();
            data.resize(start + size as usize, 0);
            file.read_exact(&mut data[start..]).map_err(|e| e.to_string())?;
            data.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            return response(self.request(method, &(url + "multipart"), &[("content-type", &content)], &data)?)
        }
        let res = self.request(method, &(url + "resumable"), &[("content-type", "application/json"),
            ("x-upload-content-type", "application/octet-stream"), ("x-upload-content-length", &size.to_string())], metadata.to_string().as_bytes())?;
        if !res.status().is_success() { return Err(format!("Google Drive upload failed ({})", res.status())) }
        let session = res.headers().get("location").and_then(|v| v.to_str().ok())
            .filter(|url| crate::url::origin(url) == self.base).ok_or("Invalid Google Drive upload location")?;
        let mut offset = 0;
        let mut restarted = false;
        let mut chunk = vec![0; CHUNK as usize];
        while offset < size {
            let end = (offset + CHUNK).min(size);
            let bytes = &mut chunk[..(end - offset) as usize];
            file.seek(SeekFrom::Start(offset)).and_then(|_| file.read_exact(bytes)).map_err(|e| e.to_string())?;
            let range = format!("bytes {offset}-{}/{size}", end - 1);
            let sent = self.request("PUT", session, &[("content-type", "application/octet-stream"), ("content-range", &range)], bytes);
            // An interrupted PUT may have committed any prefix. Ask Drive before sending more.
            let res = match sent {
                Ok(r) if !r.status().is_server_error() => r,
                _ => {
                    let status = self.request("PUT", session, &[("content-range", &format!("bytes */{size}"))], &[])?;
                    // No Range means Drive received nothing. Retry the first chunk only once.
                    if offset == 0 && !restarted && status.status().as_u16() == 308 && !status.headers().contains_key("range") {
                        restarted = true;
                        continue
                    }
                    status
                }
            };
            if res.status().as_u16() != 308 { return response(res) }
            offset = res.headers().get("range").and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("bytes=0-")).and_then(|s| s.parse::<u64>().ok())
                .filter(|n| *n >= offset && *n < end).ok_or("Google Drive upload stalled")? + 1;
        }
        Err("Google Drive did not confirm the upload".into())
    }
}
