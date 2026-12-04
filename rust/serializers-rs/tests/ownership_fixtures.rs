//! Replays `make-ownership-fixtures.mjs`: for every platform id (dedicated, generic and an
//! unknown one), project and global, `get_platform_serializer` and the serializer step of
//! `attachResourceOwnership` through `ResourcePaths`, against what the original recorded on
//! the same empty tree. Compared: the combined serialize, each resource's own paths and the
//! files with their ownership, values and error texts exactly. A `Held:` error (a serializer
//! branch the port refuses) counts as a hold, never as a match.

use fs_layer_rs::capture::{Encoding, SerializedFile};
use fs_layer_rs::materialization_ownership::{
    OwnedFile, ResourcePathSerializer, attach_resource_ownership,
};
use models_rs::resource::Resource;
use serde_json::{Map, Value, json};
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::platform_serializers::{ResourcePaths, get_platform_serializer};
use std::fs;

fn outcome<T>(got: Result<T, String>, show: impl Fn(T) -> Value) -> Value {
    match got {
        Ok(v) => json!({ "ok": show(v) }),
        Err(e) => json!({ "err": e }),
    }
}

fn is_held(v: &Value) -> bool {
    v["err"]
        .as_str()
        .is_some_and(|e| e.starts_with(serializers_rs::HELD_PREFIX))
}

fn owned_file(v: &Value) -> OwnedFile {
    OwnedFile {
        file: SerializedFile {
            path: v["path"].as_str().unwrap().to_owned(),
            content: v["content"].as_str().unwrap().to_owned(),
            encoding: match v.get("encoding").and_then(Value::as_str) {
                Some("base64") => Some(Encoding::Base64),
                Some("utf8") => Some(Encoding::Utf8),
                Some(other) => panic!("encoding {other}"),
                None => None,
            },
            managed_keys: v.get("managedKeys").cloned(),
            managed_entries: v.get("managedEntries").and_then(Value::as_object).cloned(),
        },
        ownership: None,
    }
}

/// An owned file as `JSON.stringify` prints `{ ...file, ownership }`.
fn owned_value(f: OwnedFile) -> Value {
    let mut o = Map::new();
    o.insert("path".into(), f.file.path.into());
    o.insert("content".into(), f.file.content.into());
    if let Some(e) = f.file.encoding {
        let e = match e {
            Encoding::Base64 => "base64",
            Encoding::Utf8 => "utf8",
        };
        o.insert("encoding".into(), e.into());
    }
    if let Some(k) = f.file.managed_keys {
        o.insert("managedKeys".into(), k);
    }
    if let Some(m) = f.file.managed_entries {
        o.insert("managedEntries".into(), Value::Object(m));
    }
    if let Some(ownership) = f.ownership {
        let list = ownership
            .into_iter()
            .map(|r| {
                json!({
                    "resource_id": r.resource_id,
                    "action": r.action,
                    "ownership_key": r.ownership_key,
                    "managed_container": r.managed_container,
                })
            })
            .collect();
        o.insert("ownership".into(), Value::Array(list));
    }
    Value::Object(o)
}

#[test]
fn ownership_matches_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ownership.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let (mut cases, mut paths, mut owned_files, mut held) = (0, 0, 0, 0);
    for (i, c) in fixture["cases"].as_array().unwrap().iter().enumerate() {
        let at = format!("case {i} ({} {})", c["platformId"], c["target"]);
        let _ = fs::remove_dir_all(home);
        fs::create_dir_all(format!("{home}/proj")).unwrap();
        cases += 1;
        let serializer = match get_platform_serializer(c["platformId"].as_str().unwrap()) {
            Ok(s) => s,
            Err(e) => {
                assert_eq!(Value::from(e), c["serializerErr"], "{at}");
                continue;
            }
        };
        assert!(c.get("serializerErr").is_none(), "{at}: the original threw");
        let root = c["root"].as_str().unwrap();
        let options = SerializeOptions {
            target: Some(if c["target"] == "global" {
                SerializerTarget::Global
            } else {
                SerializerTarget::Project
            }),
            ..Default::default()
        };
        let raw = c["resources"].as_array().unwrap();
        let resources: Vec<Resource> = raw
            .iter()
            .map(|r| serde_json::from_value(r.clone()).unwrap())
            .collect();
        // The resource as the serializer sees it is the recorded object.
        for (r, v) in resources.iter().zip(raw) {
            assert_eq!(&serde_json::to_value(r).unwrap(), v, "{at}: resource shape");
        }
        let combined = outcome(serializer.serialize(raw, root, &options), Value::Array);
        if is_held(&combined) {
            held += 1;
            continue;
        }
        assert_eq!(combined, c["combined"], "{at}: serialize");
        let lookup = ResourcePaths {
            serializer: &serializer,
            root_path: root,
            options: &options,
        };
        for (j, r) in resources.iter().enumerate() {
            let got = outcome(lookup.serialized_paths(r), Value::from);
            if is_held(&got) {
                held += 1;
                continue;
            }
            assert_eq!(got, c["paths"][j], "{at}: paths of resource {j}");
            paths += 1;
        }
        let files: Vec<OwnedFile> = c["combined"]["ok"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(c["extra"].as_array().unwrap())
            .map(owned_file)
            .collect();
        let got = outcome(attach_resource_ownership(files, &resources, &lookup), |v| {
            Value::Array(v.into_iter().map(owned_value).collect())
        });
        if is_held(&got) {
            held += 1;
            continue;
        }
        assert_eq!(got, c["owned"], "{at}: attachResourceOwnership");
        owned_files += got["ok"].as_array().map_or(0, Vec::len);
    }
    let _ = fs::remove_dir_all(home);
    eprintln!("{cases} cases, {paths} resource path lists, {owned_files} owned files, {held} held");
    assert_eq!(held, 0, "no serializer branch reached here is held");
}
