//! **Stash server** settings: the library folders Stash scans, the largest transcodes it makes,
//! whether it uses hardware acceleration, and how many tasks it runs at once — the same
//! `configuration.general` the web interface's *Library* and *System* pages change.
//!
//! Each change is sent on its own as a `configureGeneral` patch naming only that setting, so
//! everything this app does not show (and anything a newer Stash adds) is left as it was.
//! Library folders are the exception that proves the rule: Stash takes them as one list, so the
//! whole list is sent, built from the one Stash answered last.
//!
//! Folders are added by browsing the server's own disk ([`directory`]): the television cannot see
//! it, and a path typed on a remote is easy to get wrong.
//!
//! Everything here blocks on the network, so it is called from a worker thread
//! (`screens::stash_server`), never from the frame. The settings the pages show live in
//! [`current`], so a page pushed on top (a folder, a choice) and the page under it agree.
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Value};
use std::sync::Mutex;

/// The largest size Stash makes a transcode at (`StreamingResolutionEnum`), smallest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Resolution {
    Low,
    Standard,
    StandardHd,
    FullHd,
    FourK,
    /// No limit: the file's own size.
    Original,
}

impl Resolution {
    /// Every size, in the order the choice page lists them.
    pub(crate) const ALL: [Resolution; 6] =
        [Resolution::Low, Resolution::Standard, Resolution::StandardHd, Resolution::FullHd, Resolution::FourK, Resolution::Original];

    /// Stash's enum name.
    pub(crate) fn wire(self) -> &'static str {
        match self {
            Resolution::Low => "LOW",
            Resolution::Standard => "STANDARD",
            Resolution::StandardHd => "STANDARD_HD",
            Resolution::FullHd => "FULL_HD",
            Resolution::FourK => "FOUR_K",
            Resolution::Original => "ORIGINAL",
        }
    }

    /// The size Stash's enum name stands for; anything unknown (or unset) reads as no limit,
    /// which is what Stash does with it.
    pub(crate) fn from_wire(name: &str) -> Resolution {
        Resolution::ALL.into_iter().find(|r| r.wire() == name).unwrap_or(Resolution::Original)
    }

    /// The size as the viewer knows it ("720p"); `None` for [`Resolution::Original`], which the
    /// page words in the viewer's language.
    pub(crate) fn lines(self) -> Option<&'static str> {
        match self {
            Resolution::Low => Some("240p"),
            Resolution::Standard => Some("480p"),
            Resolution::StandardHd => Some("720p"),
            Resolution::FullHd => Some("1080p"),
            Resolution::FourK => Some("4K"),
            Resolution::Original => None,
        }
    }
}

/// The parallel-task counts offered (`0` is Stash's *automatic*: one per processor core).
pub(crate) const PARALLEL: [u32; 5] = [0, 1, 2, 4, 8];

/// One of Stash's library folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Folder {
    /// The folder's path on the server.
    pub(crate) path: String,
    /// Videos in it are not scanned.
    pub(crate) exclude_video: bool,
    /// Images in it are not scanned.
    pub(crate) exclude_image: bool,
}

/// What a library folder is scanned for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Contents {
    Both,
    Videos,
    Images,
}

impl Contents {
    /// Every choice, in the order the folder page lists them.
    pub(crate) const ALL: [Contents; 3] = [Contents::Both, Contents::Videos, Contents::Images];

    /// What `folder` is scanned for. A folder excluded from both (only the web interface can do
    /// that) reads as videos and images, which is what choosing that row would make it.
    pub(crate) fn of(folder: &Folder) -> Contents {
        match (folder.exclude_video, folder.exclude_image) {
            (false, true) => Contents::Videos,
            (true, false) => Contents::Images,
            _ => Contents::Both,
        }
    }

    /// `folder` scanned for this.
    pub(crate) fn apply(self, folder: &Folder) -> Folder {
        Folder { path: folder.path.clone(), exclude_video: self == Contents::Images, exclude_image: self == Contents::Videos }
    }
}

/// The server settings the page shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct General {
    pub(crate) folders: Vec<Folder>,
    /// The largest transcode Generate makes.
    pub(crate) max_transcode: Resolution,
    /// The largest transcode made while a scene plays.
    pub(crate) max_streaming: Resolution,
    /// Whether ffmpeg may use the server's video hardware.
    pub(crate) hardware_acceleration: bool,
    /// How many tasks run at once (`0`: automatic).
    pub(crate) parallel_tasks: u32,
}

/// One setting, changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    /// The whole list of library folders.
    Folders(Vec<Folder>),
    MaxTranscode(Resolution),
    MaxStreaming(Resolution),
    HardwareAcceleration(bool),
    ParallelTasks(u32),
}

impl Change {
    /// The `ConfigGeneralInput` that changes only this.
    fn input(&self) -> Value {
        match self {
            Change::Folders(folders) => json!({ "stashes": folders.iter().map(|f| json!({
                "path": f.path, "excludeVideo": f.exclude_video, "excludeImage": f.exclude_image,
            })).collect::<Vec<_>>() }),
            Change::MaxTranscode(r) => json!({ "maxTranscodeSize": r.wire() }),
            Change::MaxStreaming(r) => json!({ "maxStreamingTranscodeSize": r.wire() }),
            Change::HardwareAcceleration(on) => json!({ "transcodeHardwareAcceleration": on }),
            Change::ParallelTasks(n) => json!({ "parallelTasks": n }),
        }
    }
}

/// The fields [`read`] and [`save`] ask for.
const FIELDS: &str = "stashes { path excludeVideo excludeImage } maxTranscodeSize maxStreamingTranscodeSize transcodeHardwareAcceleration parallelTasks";

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

/// The settings from a `ConfigGeneralResult`. `None` when it has no folder list (not a Stash
/// answer).
fn general_of(v: &Value) -> Option<General> {
    let folders = v["stashes"].as_array()?.iter().filter_map(|f| Some(Folder {
        path: f["path"].as_str()?.to_string(),
        exclude_video: f["excludeVideo"].as_bool().unwrap_or(false),
        exclude_image: f["excludeImage"].as_bool().unwrap_or(false),
    })).collect();
    Some(General {
        folders,
        max_transcode: Resolution::from_wire(v["maxTranscodeSize"].as_str().unwrap_or("")),
        max_streaming: Resolution::from_wire(v["maxStreamingTranscodeSize"].as_str().unwrap_or("")),
        hardware_acceleration: v["transcodeHardwareAcceleration"].as_bool().unwrap_or(false),
        parallel_tasks: v["parallelTasks"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
    })
}

/// Read the settings, and keep them as [`current`]. **Blocking.**
pub(crate) fn read(client: &Client) -> Result<General, GqlError> {
    let data = query(client, &format!("{{ configuration {{ general {{ {FIELDS} }} }} }}"), json!({}))?;
    let general = general_of(&data["configuration"]["general"]).ok_or(GqlError::Malformed)?;
    set_current(general.clone());
    Ok(general)
}

/// Save one setting, and keep what Stash answers as [`current`]. **Blocking.**
pub(crate) fn save(client: &Client, change: &Change) -> Result<General, GqlError> {
    let data = query(client, &format!("mutation Save($input: ConfigGeneralInput!) {{ configureGeneral(input: $input) {{ {FIELDS} }} }}"),
        json!({ "input": change.input() }))?;
    let general = general_of(&data["configureGeneral"]).ok_or(GqlError::Malformed)?;
    set_current(general.clone());
    Ok(general)
}

/// A folder on the server's disk, as the browse page shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Directory {
    /// Its path.
    pub(crate) path: String,
    /// The folder above it (`None` at the top of the disk).
    pub(crate) parent: Option<String>,
    /// The folders in it, by path, as Stash sorts them.
    pub(crate) directories: Vec<String>,
}

/// A folder on the server's disk; `None` asks for the server's home folder. **Blocking.**
pub(crate) fn directory(client: &Client, path: Option<&str>) -> Result<Directory, GqlError> {
    let data = query(client, "query Dir($path: String) { directory(path: $path) { path parent directories } }", json!({ "path": path }))?;
    let d = &data["directory"];
    Ok(Directory {
        path: d["path"].as_str().ok_or(GqlError::Malformed)?.to_string(),
        parent: d["parent"].as_str().filter(|p| !p.is_empty()).map(str::to_string),
        directories: d["directories"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_string)).collect()).unwrap_or_default(),
    })
}

/// The last part of a server path ("Videos" from "/srv/media/Videos"), or the path itself when it
/// has none (a disk's root).
pub(crate) fn last_part(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|p| !p.is_empty()).unwrap_or(path)
}

/// The folder a server path is in ("/srv/media" from "/srv/media/Videos"), or `None` at the top
/// of a disk.
pub(crate) fn parent_of(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let cut = trimmed.rfind(['/', '\\'])?;
    match &trimmed[..cut] {
        // "/media" is in "/".
        "" => (cut == 0 && trimmed.len() > 1).then(|| trimmed[..1].to_string()),
        // `C:\Media` is in `C:\`.
        p if p.ends_with(':') => Some(trimmed[..=cut].to_string()),
        p => Some(p.to_string()),
    }
}

/// The settings Stash answered last.
static CURRENT: Mutex<Option<General>> = Mutex::new(None);

/// The settings Stash answered last, if read this session.
pub(crate) fn current() -> Option<General> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Keep `general` as the settings Stash answered last, and wake the frame so open pages follow.
fn set_current(general: General) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(general);
    nj_machine::idle::invalidate();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stash_answer_reads_into_the_settings() {
        let v = json!({
            "stashes": [{ "path": "/media", "excludeVideo": false, "excludeImage": true }, { "path": "/pics", "excludeVideo": true, "excludeImage": false }],
            "maxTranscodeSize": "STANDARD_HD", "maxStreamingTranscodeSize": null,
            "transcodeHardwareAcceleration": true, "parallelTasks": 4,
        });
        let g = general_of(&v).unwrap();
        assert_eq!(g.folders.len(), 2);
        assert_eq!(Contents::of(&g.folders[0]), Contents::Videos);
        assert_eq!(Contents::of(&g.folders[1]), Contents::Images);
        assert_eq!(g.max_transcode, Resolution::StandardHd);
        assert_eq!(g.max_streaming, Resolution::Original, "unset is no limit");
        assert!(g.hardware_acceleration);
        assert_eq!(g.parallel_tasks, 4);
        assert!(general_of(&json!({})).is_none());
    }

    #[test]
    fn each_change_names_only_its_setting() {
        assert_eq!(Change::MaxStreaming(Resolution::FullHd).input(), json!({ "maxStreamingTranscodeSize": "FULL_HD" }));
        assert_eq!(Change::ParallelTasks(0).input(), json!({ "parallelTasks": 0 }));
        let folder = Folder { path: "/a".into(), exclude_video: false, exclude_image: false };
        assert_eq!(Change::Folders(vec![Contents::Images.apply(&folder)]).input(),
            json!({ "stashes": [{ "path": "/a", "excludeVideo": true, "excludeImage": false }] }));
    }

    #[test]
    fn every_size_round_trips_and_a_folder_has_a_short_name() {
        for r in Resolution::ALL {
            assert_eq!(Resolution::from_wire(r.wire()), r);
        }
        assert_eq!(last_part("/srv/media/Videos/"), "Videos");
        assert_eq!(last_part("C:\\Media"), "Media");
        assert_eq!(last_part("/"), "/");
        assert_eq!(parent_of("/srv/media/Videos/").as_deref(), Some("/srv/media"));
        assert_eq!(parent_of("/media").as_deref(), Some("/"));
        assert_eq!(parent_of("C:\\Media").as_deref(), Some("C:\\"));
        assert_eq!(parent_of("/"), None);
    }

    #[test]
    fn a_folder_excluded_from_both_reads_as_both() {
        let f = Folder { path: "/x".into(), exclude_video: true, exclude_image: true };
        assert_eq!(Contents::of(&f), Contents::Both);
    }
}
