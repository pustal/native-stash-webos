//! **Saved filters**: the scene filters saved in Stash's web UI, each shown as a series.
//!
//! Stash keeps a saved filter as its web UI wrote it: the search text and sort (`find_filter`),
//! and the criteria (`object_filter`) in the UI's own shape, which is close to — but not quite —
//! the `SceneFilterType` that `findScenes` takes ([`scene_filter`]). A criterion this module cannot
//! translate, or one the server refuses, is left out and logged rather than failing the whole
//! filter ([`checked_filter`]): a filter that shows a few more scenes than in the web UI is more
//! useful on a television than one that shows none.
use super::convert::{self, text};
use super::gateway::{self, ok, Answer, Ctx, Request};
use super::graphql::GqlError;
use super::ids::Source;
use super::queries;
use super::series::{self, Contents};
use serde_json::{json, Map, Value};

/// The saved scene filters.
fn all(ctx: &Ctx<'_>) -> Result<Vec<Value>, GqlError> {
    Ok(ctx.gql(queries::SAVED_FILTERS, json!({}))?["findSavedFilters"].as_array().cloned().unwrap_or_default())
}

/// Whether the server has any saved scene filter (the *Saved filters* library is only listed then).
pub(super) fn any(ctx: &Ctx<'_>) -> bool {
    all(ctx).is_ok_and(|list| !list.is_empty())
}

/// The saved filter `id`.
fn one(ctx: &Ctx<'_>, id: &str) -> Result<Option<Value>, GqlError> {
    Ok(all(ctx)?.into_iter().find(|f| text(f, "id") == Some(id)))
}

/// A saved filter's scene filter and order.
pub(super) fn contents(ctx: &Ctx<'_>, id: &str) -> Result<Contents, GqlError> {
    let Some(saved) = one(ctx, id)? else {
        // A filter deleted since it was opened lists nothing, not everything.
        return Ok(Contents { filter: json!({ "id": { "value": 0, "modifier": "EQUALS" } }), sort: "title".into(), direction: "ASC" });
    };
    Ok(contents_of(ctx, &saved))
}

fn contents_of(ctx: &Ctx<'_>, saved: &Value) -> Contents {
    let find = &saved["find_filter"];
    let sort = match text(find, "sort") {
        Some(s) if s.starts_with("random") => format!("random_{}", gateway::random_seed()),
        Some(s) => s.to_string(),
        None => "date".into(),
    };
    let direction = if text(find, "direction").is_some_and(|d| d.eq_ignore_ascii_case("ASC")) { "ASC" } else { "DESC" };
    let mut filter = checked_filter(ctx, text(saved, "id").unwrap_or(""), &scene_filter(&saved["object_filter"]));
    if let Some(q) = text(find, "q") {
        // The saved search text: a title, details or file path match, as Stash's own search does.
        // `{A, OR: {B, OR: {C}}}` is Stash's way of writing A or B or C.
        filter = and(filter, json!({ "title": { "value": q, "modifier": "INCLUDES" },
            "OR": { "details": { "value": q, "modifier": "INCLUDES" }, "OR": { "path": { "value": q, "modifier": "INCLUDES" } } } }));
    }
    Contents { filter, sort, direction }
}

/// Two scene filters that must both match.
fn and(a: Value, b: Value) -> Value {
    if a.as_object().is_some_and(Map::is_empty) {
        return b;
    }
    let mut a = a;
    a["AND"] = b;
    a
}

/// A saved filter as the Stash object [`series::series`] reads, with its scene count.
pub(super) fn object(ctx: &Ctx<'_>, id: &str) -> Result<Option<Value>, GqlError> {
    let Some(mut saved) = one(ctx, id)? else { return Ok(None) };
    saved["scene_count"] = json!(count(ctx, &contents_of(ctx, &saved))?);
    Ok(Some(saved))
}

fn count(ctx: &Ctx<'_>, c: &Contents) -> Result<i64, GqlError> {
    let data = ctx.gql(queries::SCENE_IDS, json!({ "filter": { "per_page": 0 }, "scene_filter": c.filter }))?;
    Ok(data["findScenes"]["count"].as_i64().unwrap_or(0))
}

/// `GET /Items?ParentId={Saved filters}`: every saved scene filter, as a series. Saved filters are
/// few, so the page is cut here rather than by the server.
pub(super) fn listing(ctx: &Ctx<'_>, req: &Request) -> Answer {
    let mut rows = series_of_all(ctx, req.param("searchterm"))?;
    if req.list("sortby").first().is_some_and(|s| s == "Random") {
        rows.reverse();
    }
    let total = rows.len() as i64;
    let start = req.int("startindex").unwrap_or(0).max(0);
    let limit = req.int("limit").unwrap_or(total).max(0);
    let page = rows.into_iter().skip(start as usize).take(limit as usize).collect();
    Ok(ok(convert::query_result(page, total, start)))
}

/// Saved filters named like `q`, as series, for search.
pub(super) fn search(ctx: &Ctx<'_>, q: &str, limit: i64) -> Result<Vec<Value>, GqlError> {
    Ok(series_of_all(ctx, Some(q))?.into_iter().take(limit.max(0) as usize).collect())
}

fn series_of_all(ctx: &Ctx<'_>, q: Option<&str>) -> Result<Vec<Value>, GqlError> {
    let wanted = q.map(str::to_lowercase);
    let mut rows = Vec::new();
    for mut saved in all(ctx)? {
        let name = text(&saved, "name").unwrap_or("").to_lowercase();
        if wanted.as_deref().is_some_and(|w| !name.contains(w)) {
            continue;
        }
        let Some(n) = text(&saved, "id").and_then(|i| i.parse::<u64>().ok()) else { continue };
        saved["scene_count"] = json!(count(ctx, &contents_of(ctx, &saved))?);
        rows.extend(series::series(Source::SavedFilter(n), &saved, &ctx.server_id));
    }
    rows.sort_by_key(|r| r["SortName"].as_str().unwrap_or("").to_string());
    Ok(rows)
}

/// The web UI's criteria → `SceneFilterType`.
///
/// The UI stores each criterion as `{ modifier, value }`, where `value` is
///
/// * `{ items: [{id, label}], excluded: [...], depth }` for tags, performers, studios, groups —
///   → `{ value: [ids], excludes: [ids], modifier, depth }`;
/// * `{ value, value2 }` for numbers, dates and durations → `{ value, value2, modifier }`;
/// * a bare string or number → `{ value, modifier }`;
/// * `"true"` / `"false"` for the yes/no criteria, which `SceneFilterType` takes as plain booleans.
///
/// Nested `AND`/`OR`/`NOT` filters and anything else of another shape are left out.
pub(super) fn scene_filter(object_filter: &Value) -> Value {
    let mut out = Map::new();
    let Some(criteria) = object_filter.as_object() else { return json!({}) };
    for (name, c) in criteria {
        if let Some(v) = criterion(name, c) {
            out.insert(name.clone(), v);
        }
    }
    Value::Object(out)
}

/// The yes/no criteria of `SceneFilterType`: plain booleans there, `"true"`/`"false"` in the UI.
const BOOLEANS: &[&str] = &["organized", "interactive", "performer_favorite", "has_chapters"];

fn criterion(name: &str, c: &Value) -> Option<Value> {
    if matches!(name, "AND" | "OR" | "NOT") {
        return None;
    }
    let modifier = c.get("modifier").and_then(Value::as_str).unwrap_or("EQUALS");
    let value = c.get("value").unwrap_or(&Value::Null);
    if BOOLEANS.contains(&name) {
        let yes = match value {
            Value::Bool(b) => *b,
            Value::String(s) => s.eq_ignore_ascii_case("true"),
            _ => return None,
        };
        return Some(json!(yes));
    }
    match value {
        Value::Object(o) if o.contains_key("items") => {
            let ids = |key: &str| -> Vec<Value> {
                o.get(key).and_then(Value::as_array).into_iter().flatten()
                    .filter_map(|i| i.get("id").cloned().or_else(|| i.as_str().map(|s| json!(s)))).collect()
            };
            let mut v = json!({ "value": ids("items"), "modifier": modifier });
            let excluded = ids("excluded");
            if !excluded.is_empty() {
                v["excludes"] = json!(excluded);
            }
            if let Some(depth) = o.get("depth").filter(|d| d.is_number()) {
                v["depth"] = depth.clone();
            }
            Some(v)
        }
        Value::Object(o) if o.contains_key("value") => {
            let mut v = json!({ "value": o["value"], "modifier": modifier });
            if let Some(v2) = o.get("value2").filter(|v| !v.is_null()) {
                v["value2"] = v2.clone();
            }
            Some(v)
        }
        Value::String(_) | Value::Number(_) => Some(json!({ "value": value, "modifier": modifier })),
        Value::Null if matches!(modifier, "IS_NULL" | "NOT_NULL") => Some(json!({ "value": "", "modifier": modifier })),
        _ => None,
    }
}

/// `filter` with every criterion the server refuses taken out (each is tried on its own once the
/// whole filter is refused), so one criterion this module translated wrongly costs only itself.
fn checked_filter(ctx: &Ctx<'_>, saved_id: &str, filter: &Value) -> Value {
    let probe = |f: &Value| ctx.gql(queries::SCENE_IDS, json!({ "filter": { "per_page": 0 }, "scene_filter": f }));
    match probe(filter) {
        Err(GqlError::Server(_)) => {}
        _ => return filter.clone(),
    }
    let mut kept = Map::new();
    for (name, c) in filter.as_object().into_iter().flatten() {
        let one = json!({ name.clone(): c.clone() });
        if matches!(probe(&one), Err(GqlError::Server(_))) {
            nj_base::eventlog::log(&format!("stash: saved filter {saved_id}: the criterion '{name}' was left out (the server refused it)"));
        } else {
            kept.insert(name.clone(), c.clone());
        }
    }
    Value::Object(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_web_ui_criteria_become_a_scene_filter() {
        let ui = json!({
            "tags": { "modifier": "INCLUDES_ALL", "value": { "items": [{ "id": "1", "label": "Nature" }, { "id": "2", "label": "Travel" }], "excluded": [{ "id": "3", "label": "x" }], "depth": -1 } },
            "rating100": { "modifier": "GREATER_THAN", "value": { "value": 60 } },
            "duration": { "modifier": "BETWEEN", "value": { "value": 60, "value2": 600 } },
            "title": { "modifier": "INCLUDES", "value": "trail" },
            "organized": { "modifier": "EQUALS", "value": "true" },
            "OR": { "tags": {} },
        });
        let f = scene_filter(&ui);
        assert_eq!(f["tags"], json!({ "value": ["1", "2"], "excludes": ["3"], "modifier": "INCLUDES_ALL", "depth": -1 }));
        assert_eq!(f["rating100"], json!({ "value": 60, "modifier": "GREATER_THAN" }));
        assert_eq!(f["duration"], json!({ "value": 60, "value2": 600, "modifier": "BETWEEN" }));
        assert_eq!(f["title"], json!({ "value": "trail", "modifier": "INCLUDES" }));
        assert_eq!(f["organized"], json!(true));
        assert!(f.get("OR").is_none(), "nested filters are left out");
    }

    #[test]
    fn an_empty_or_odd_saved_filter_is_an_empty_scene_filter() {
        assert_eq!(scene_filter(&Value::Null), json!({}));
        assert_eq!(scene_filter(&json!({ "tags": { "value": [1, 2] } })), json!({}), "an unknown shape is left out");
    }
}
