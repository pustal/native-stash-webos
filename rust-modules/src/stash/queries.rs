//! The GraphQL documents the backend sends, in one place.
//!
//! Each list query asks for exactly the fields [`super::convert`] reads, through the shared
//! fragments below, so one change to what a card shows is one change here. Every document was
//! checked against Stash v0.32's schema; the oldest Stash this app supports is v0.27 (the version
//! that renamed movies to groups), and none of these fields is newer than that.

/// What a scene card, a detail page and the player read: titles, artwork, the file's technical
/// facts, the people and tags, markers and the viewer's progress.
pub(crate) const SCENE_FIELDS: &str = "
fragment SceneFields on Scene {
  id title details date rating100 created_at updated_at
  resume_time play_count last_played_at
  files { path basename size duration video_codec audio_codec width height frame_rate bit_rate format }
  paths { screenshot sprite vtt }
  studio { id name }
  performers { id name image_path }
  tags { id name }
  scene_markers { id title seconds end_seconds primary_tag { name } }
  groups { group { id name } scene_index }
  captions { language_code caption_type }
}";

/// What a performer card and a person page read.
pub(crate) const PERFORMER_FIELDS: &str = "
fragment PerformerFields on Performer {
  id name disambiguation details birthdate death_date country image_path favorite scene_count rating100 created_at updated_at
}";

/// What a group (collection) card and page read.
pub(crate) const GROUP_FIELDS: &str = "
fragment GroupFields on Group {
  id name synopsis date rating100 front_image_path back_image_path scene_count created_at updated_at studio { id name }
}";

/// What a studio card and page read.
pub(crate) const STUDIO_FIELDS: &str = "
fragment StudioFields on Studio {
  id name details image_path scene_count rating100 favorite created_at updated_at parent_studio { id name }
}";

/// What a tag card and page read.
pub(crate) const TAG_FIELDS: &str = "
fragment TagFields on Tag {
  id name description image_path scene_count favorite created_at updated_at
}";

/// What a marker card and page read: the marker, and its scene in full (a marker plays its scene).
pub(crate) fn marker_fields() -> String {
    format!(
        "
fragment MarkerFields on SceneMarker {{
  id title seconds end_seconds created_at updated_at primary_tag {{ id name }} tags {{ id name }}
  scene {{ ...SceneFields }}
}}{SCENE_FIELDS}"
    )
}

/// A page of scenes. `$filter` is Stash's `FindFilterType` (page, per_page, sort, direction, q),
/// `$scene_filter` its `SceneFilterType`, `$ids` restricts the answer to those scenes.
pub(crate) fn find_scenes() -> String {
    format!(
        "query FindScenes($filter: FindFilterType, $scene_filter: SceneFilterType, $ids: [ID!]) {{
  findScenes(filter: $filter, scene_filter: $scene_filter, ids: $ids) {{ count scenes {{ ...SceneFields }} }}
}}{SCENE_FIELDS}"
    )
}

/// One scene, in full.
pub(crate) fn find_scene() -> String {
    format!("query FindScene($id: ID!) {{ findScene(id: $id) {{ ...SceneFields }} }}{SCENE_FIELDS}")
}

/// A page of performers.
pub(crate) fn find_performers() -> String {
    format!(
        "query FindPerformers($filter: FindFilterType, $performer_filter: PerformerFilterType, $ids: [ID!]) {{
  findPerformers(filter: $filter, performer_filter: $performer_filter, ids: $ids) {{ count performers {{ ...PerformerFields }} }}
}}{PERFORMER_FIELDS}"
    )
}

/// A page of groups.
pub(crate) fn find_groups() -> String {
    format!(
        "query FindGroups($filter: FindFilterType, $group_filter: GroupFilterType, $ids: [ID!]) {{
  findGroups(filter: $filter, group_filter: $group_filter, ids: $ids) {{ count groups {{ ...GroupFields }} }}
}}{GROUP_FIELDS}"
    )
}

/// A page of studios.
pub(crate) fn find_studios() -> String {
    format!(
        "query FindStudios($filter: FindFilterType, $studio_filter: StudioFilterType, $ids: [ID!]) {{
  findStudios(filter: $filter, studio_filter: $studio_filter, ids: $ids) {{ count studios {{ ...StudioFields }} }}
}}{STUDIO_FIELDS}"
    )
}

/// A page of tags.
pub(crate) fn find_tags() -> String {
    format!(
        "query FindTags($filter: FindFilterType, $tag_filter: TagFilterType, $ids: [ID!]) {{
  findTags(filter: $filter, tag_filter: $tag_filter, ids: $ids) {{ count tags {{ ...TagFields }} }}
}}{TAG_FIELDS}"
    )
}

/// A page of scene markers.
pub(crate) fn find_markers() -> String {
    format!(
        "query FindMarkers($filter: FindFilterType, $scene_marker_filter: SceneMarkerFilterType, $ids: [ID!]) {{
  findSceneMarkers(filter: $filter, scene_marker_filter: $scene_marker_filter, ids: $ids) {{ count scene_markers {{ ...MarkerFields }} }}
}}{}",
        marker_fields()
    )
}

/// Only the ids of a listing's scenes, in its order (and how many there are): where a scene sits
/// in a series, and a shuffle's draw, without the weight of every scene's details.
pub(crate) const SCENE_IDS: &str = "
query SceneIds($filter: FindFilterType, $scene_filter: SceneFilterType) {
  findScenes(filter: $filter, scene_filter: $scene_filter) { count scenes { id } }
}";

/// The saved scene filters, as Stash's own web UI saved them.
pub(crate) const SAVED_FILTERS: &str = "
query SavedFilters { findSavedFilters(mode: SCENES) { id name find_filter { q sort direction } object_filter } }";

/// Every tag that is used on at least one scene, by name: the genre and tag menus.
pub(crate) const SCENE_TAGS: &str = "
query SceneTags {
  findTags(tag_filter: { scene_count: { value: 0, modifier: GREATER_THAN } }, filter: { per_page: -1, sort: \"name\", direction: ASC }) {
    tags { id name }
  }
}";

/// Every studio with at least one scene, by name: the studio filter menu.
pub(crate) const SCENE_STUDIOS: &str = "
query SceneStudios {
  findStudios(studio_filter: { scene_count: { value: 0, modifier: GREATER_THAN } }, filter: { per_page: -1, sort: \"name\", direction: ASC }) {
    studios { id name }
  }
}";

/// The studios with any of these names (the studio filter names studios by name).
pub(crate) const STUDIOS_NAMED: &str = "
query StudiosNamed($regex: String!) {
  findStudios(studio_filter: { name: { value: $regex, modifier: MATCHES_REGEX } }, filter: { per_page: -1 }) { studios { id name } }
}";

/// The tags with any of these names (the listing's tag filter names tags by name).
pub(crate) const TAGS_NAMED: &str = "
query TagsNamed($regex: String!) {
  findTags(tag_filter: { name: { value: $regex, modifier: MATCHES_REGEX } }, filter: { per_page: -1 }) { tags { id name } }
}";

/// The server's version and state; with a credential, also the account's username.
pub(crate) const SERVER_INFO: &str = "query ServerInfo { version { version } systemStatus { status } }";

/// The signed-in account's username, and the web UI settings that hold *Minimum play percent*.
pub(crate) const ACCOUNT: &str = "query Account { configuration { general { username } ui } }";

/// The account's API key (empty when none was ever made) and username, read once with the session
/// cookie of a username-and-password sign-in.
pub(crate) const ACCOUNT_KEY: &str = "query AccountKey { configuration { general { apiKey username } } }";

/// Makes the account's API key, for an account that has none yet (the same as *Generate* under
/// Stash → Settings → Security). Never asked when a key exists: a new key retires the old one.
pub(crate) const GENERATE_KEY: &str = "mutation GenerateKey { generateAPIKey(input: {}) }";

/// Saves the viewer's place in a scene, and how long they watched since the last save.
pub(crate) const SAVE_ACTIVITY: &str =
    "mutation SaveActivity($id: ID!, $resume: Float, $duration: Float) { sceneSaveActivity(id: $id, resume_time: $resume, playDuration: $duration) }";

/// Clears a scene's resume point (it was watched to the end).
pub(crate) const RESET_RESUME: &str =
    "mutation ResetResume($id: ID!) { sceneResetActivity(id: $id, reset_resume: true, reset_duration: false) }";

/// Counts one more play of a scene.
pub(crate) const ADD_PLAY: &str = "mutation AddPlay($id: ID!) { sceneAddPlay(id: $id) { count } }";

/// Marks a scene unwatched: no plays, no resume point.
pub(crate) const RESET_PLAYS: &str = "mutation ResetPlays($id: ID!) { sceneResetPlayCount(id: $id) }";

/// Marks a studio as a favourite, or not.
pub(crate) const STUDIO_FAVOURITE: &str =
    "mutation StudioFavourite($id: ID!, $favorite: Boolean) { studioUpdate(input: { id: $id, favorite: $favorite }) { id favorite } }";

/// Marks a tag as a favourite, or not.
pub(crate) const TAG_FAVOURITE: &str =
    "mutation TagFavourite($id: ID!, $favorite: Boolean) { tagUpdate(input: { id: $id, favorite: $favorite }) { id favorite } }";

/// Marks a performer as a favourite, or not.
pub(crate) const PERFORMER_FAVOURITE: &str =
    "mutation PerformerFavourite($id: ID!, $favorite: Boolean) { performerUpdate(input: { id: $id, favorite: $favorite }) { id favorite } }";
