//! Files over SSH for tests. Everything it does stays inside one folder: "/" is
//! that folder, and a path that leads out of it, or through a link, is refused.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use russh_sftp::protocol::{Attrs, Data, File as Item, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status, StatusCode};
use russh_sftp::server::Handler;

pub struct Folder {
    home: PathBuf,
    files: HashMap<Vec<u8>, Open>,
    last: u32,
}

enum Open {
    File(File, PathBuf),
    /// What is in it. None: that was told.
    Folder(Option<Vec<Item>>),
}

type Answer<T> = Result<T, StatusCode>;

fn why(e: std::io::Error) -> StatusCode {
    if e.kind() == std::io::ErrorKind::NotFound { StatusCode::NoSuchFile } else { StatusCode::Failure }
}

fn good(id: u32) -> Answer<Status> {
    Ok(Status { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: String::new() })
}

fn about(path: &Path) -> Answer<FileAttributes> {
    let m = fs::symlink_metadata(path).map_err(why)?;
    let time = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as u32);
    Ok(FileAttributes { size: Some(m.len()), uid: Some(1000), gid: Some(1000), permissions: Some(if m.is_dir() { 0o40755 } else { 0o100644 }), atime: time, mtime: time, ..FileAttributes::empty() })
}

impl Folder {
    pub fn new(home: &Path) -> Self {
        assert!(home.is_absolute() && home.starts_with(std::env::temp_dir()), "only in the folder for temporary files");
        Folder { home: home.to_owned(), files: HashMap::new(), last: 0 }
    }

    fn at(&self, path: SftpString) -> Answer<PathBuf> {
        let path = path.into_string().map_err(|_| StatusCode::BadMessage)?;
        let mut at = self.home.clone();
        for part in path.split('/').filter(|p| !matches!(*p, "" | ".")) {
            if part == ".." || part.contains(['\\', ':']) || fs::symlink_metadata(&at).is_ok_and(|m| m.is_symlink()) {
                return Err(StatusCode::PermissionDenied);
            }
            at.push(part);
        }
        Ok(at)
    }

    /// Something in the folder, never the folder itself.
    fn inside(&self, path: SftpString) -> Answer<PathBuf> {
        self.at(path).and_then(|p| if p == self.home { Err(StatusCode::PermissionDenied) } else { Ok(p) })
    }

    fn keep(&mut self, id: u32, open: Open) -> Answer<Handle> {
        self.last += 1;
        let name = self.last.to_be_bytes().to_vec();
        self.files.insert(name.clone(), open);
        Ok(Handle { id, handle: name.into() })
    }

    fn file(&mut self, handle: &SftpHandle) -> Answer<(&mut File, &Path)> {
        match self.files.get_mut(handle.as_bytes()) {
            Some(Open::File(f, p)) => Ok((f, p)),
            _ => Err(StatusCode::Failure),
        }
    }
}

impl Handler for Folder {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn open(&mut self, id: u32, name: SftpString, how: OpenFlags, _: FileAttributes) -> Answer<Handle> {
        let path = self.inside(name)?;
        let write = how.contains(OpenFlags::WRITE);
        let (create, only_new) = (how.contains(OpenFlags::CREATE), how.contains(OpenFlags::EXCLUDE));
        let file = File::options().read(true).write(write).truncate(how.contains(OpenFlags::TRUNCATE)).create(create && !only_new).create_new(only_new).open(&path).map_err(why)?;
        self.keep(id, Open::File(file, path))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Answer<Status> {
        self.files.remove(handle.as_bytes()).ok_or(StatusCode::Failure)?;
        good(id)
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Answer<Data> {
        let (file, _) = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(why)?;
        let mut data = vec![];
        file.take(len.min(256 << 10).into()).read_to_end(&mut data).map_err(why)?;
        if data.is_empty() { Err(StatusCode::Eof) } else { Ok(Data { id, data }) }
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Answer<Status> {
        let (file, _) = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).and_then(|_| file.write_all(&data)).map_err(why)?;
        good(id)
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Answer<Attrs> {
        Ok(Attrs { id, attrs: about(&self.at(path)?)? })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Answer<Attrs> {
        self.lstat(id, path).await
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Answer<Attrs> {
        Ok(Attrs { id, attrs: about(self.file(&handle)?.1)? })
    }

    async fn setstat(&mut self, id: u32, path: SftpString, a: FileAttributes) -> Answer<Status> {
        if let Some(t) = a.mtime {
            let file = File::options().write(true).open(self.inside(path)?).map_err(why)?;
            file.set_modified(UNIX_EPOCH + Duration::from_secs(t.into())).map_err(why)?;
        }
        good(id)
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Answer<Handle> {
        let mut all = vec![];
        for e in fs::read_dir(self.at(path)?).map_err(why)? {
            let e = e.map_err(why)?;
            all.push(Item::new(e.file_name().to_string_lossy().into_owned(), about(&e.path())?));
        }
        self.keep(id, Open::Folder(Some(all)))
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Answer<Name> {
        match self.files.get_mut(handle.as_bytes()) {
            Some(Open::Folder(all)) => all.take().map(|files| Name { id, files }).ok_or(StatusCode::Eof),
            _ => Err(StatusCode::Failure),
        }
    }

    async fn remove(&mut self, id: u32, name: SftpString) -> Answer<Status> {
        fs::remove_file(self.inside(name)?).map_err(why)?;
        good(id)
    }

    async fn mkdir(&mut self, id: u32, path: SftpString, _: FileAttributes) -> Answer<Status> {
        fs::create_dir(self.inside(path)?).map_err(why)?;
        good(id)
    }

    /// Only an empty one, as every server does it.
    async fn rmdir(&mut self, id: u32, path: SftpString) -> Answer<Status> {
        fs::remove_dir(self.inside(path)?).map_err(why)?;
        good(id)
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Answer<Name> {
        let at = self.at(path)?;
        let short = at.strip_prefix(&self.home).map_err(|_| StatusCode::Failure)?.to_string_lossy().replace('\\', "/");
        Ok(Name { id, files: vec![Item::dummy(format!("/{short}"))] })
    }

    async fn rename(&mut self, id: u32, old: SftpString, new: SftpString) -> Answer<Status> {
        let (old, new) = (self.inside(old)?, self.inside(new)?);
        if fs::symlink_metadata(&new).is_ok() {
            return Err(StatusCode::Failure);
        }
        fs::rename(old, new).map_err(why)?;
        good(id)
    }
}
