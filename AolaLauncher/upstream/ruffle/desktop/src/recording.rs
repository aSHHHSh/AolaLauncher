use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const STATS: [&str; 5] = ["attack", "specialAttack", "defence", "specialDefence", "speed"];
const NUMBERS: [&str; 3] = ["raceId", "hp", "maxHp"];

pub struct Recording {
    file: File,
    pub path: PathBuf,
    sequence: u64,
}

impl Recording {
    pub fn create(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        for suffix in 0u32.. {
            let path = directory.join(format!("battle-{time}-{}-{suffix}.jsonl", std::process::id()));
            match File::create_new(&path) {
                Ok(file) => return Ok(Self { file, path, sequence: 0 }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("无法分配文件名"))
    }

    pub fn append(&mut self, cards: &Value) -> io::Result<()> {
        let row = frame(self.sequence + 1, cards)?;
        let mut bytes = serde_json::to_vec(&row)?;
        bytes.push(b'\n');
        self.file.write_all(&bytes)?;
        self.sequence += 1;
        Ok(())
    }
}

// Only numeric battle fields cross the recording boundary, including inside base.
fn frame(seq: u64, cards: &Value) -> io::Result<Value> {
    let units = cards.as_array().ok_or_else(|| io::Error::other("单位列表无效"))?;
    let mut clean = Vec::with_capacity(units.len());
    for unit in units {
        let index = |key: &str| unit[key].as_u64().ok_or_else(|| io::Error::other("单位位置无效"));
        let mut row = json!({"group":index("group")?, "slot":index("slot")?, "base":{}});
        for key in NUMBERS {
            row[key] = json!(unit[key].as_number());
        }
        for key in STATS {
            row["base"][key] = json!(unit["base"][key].as_number());
        }
        clean.push(row);
    }
    Ok(json!({"version":1,"seq":seq,"units":clean}))
}

// Both consumers must validate the whole stream, including unselected frames.
fn read_v1(
    reader: impl BufRead,
    selected: Option<u64>,
    mut accept: impl FnMut(Value) -> Result<(), String>,
) -> Result<(), String> {
    let mut count = 0;
    for line in reader.lines() {
        count += 1;
        let parse = || -> Result<Value, String> {
            let text = line.map_err(|e| e.to_string())?;
            let event: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            if event["version"].as_u64() != Some(1) { return Err("未知格式版本".into()); }
            if event["seq"].as_u64() != Some(count) { return Err("序号错误".into()); }
            let validated = frame(count, &event["units"]).map_err(|e| e.to_string())?;
            if validated != event { return Err("记录含未定义字段或字段类型错误".into()); }
            Ok(validated)
        };
        let event = parse().map_err(|e| format!("第 {count} 条记录：{e}"))?;
        if selected.is_none() || selected == Some(count) {
            accept(event)?;
        }
    }
    if count == 0 || selected.is_some_and(|n| n == 0 || n > count) { return Err("记录序号超出范围或文件为空".into()); }
    Ok(())
}

pub fn replay(reader: impl BufRead, selected: Option<u64>, mut output: impl Write) -> Result<(), String> {
    read_v1(reader, selected, |event| {
        writeln!(output, "{event}").map_err(|e| e.to_string())
    })
}

// The panel retains all frames for seeking. Limit input before allocating the
// entire file, and pass validated units directly to the panel without re-encoding.
pub fn load_frames(reader: impl Read) -> Result<Vec<Value>, String> {
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    reader.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("记录超过 16 MB".into());
    }
    let mut frames = Vec::new();
    let result = read_v1(bytes.as_slice(), None, |mut event| {
        frames.push(event["units"].take());
        Ok(())
    });
    let Err(error) = result else { return Ok(frames) };
    if !frames.is_empty() {
        return Err(error);
    }

    // Only unversioned single snapshots may use the legacy format. Never
    // reinterpret a malformed or unsupported JSONL record as a legacy file.
    let Ok(mut single) = serde_json::from_slice::<Value>(&bytes) else {
        return Err(error);
    };
    if single.get("version").is_some() || single.get("seq").is_some() {
        return Err(error);
    }
    let units = if single.is_array() {
        single
    } else if single["units"].is_array() {
        single["units"].take()
    } else {
        return Err("无法识别的回放文件格式".into());
    };
    if units.as_array().is_some_and(|items| items.iter().any(|unit| unit.get("myPets").is_some())) {
        return crate::insight::snapshot(&units).map(|cards| vec![cards]);
    }
    Ok(vec![units])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insight::snapshot;

    #[test]
    fn sequence_round_trip_and_privacy() {
        let a = json!({"raceId":77,"curHp":10,"name":"PRIVATE","cookie":"PRIVATE","maxBaseAbility":{"speed":0}});
        let b = json!({"raceId":77,"curHp":7,"maxBaseAbility":{"attack":{"token":"PRIVATE"}}});
        let dir = std::env::temp_dir();
        let mut writer = Recording::create(&dir).unwrap();
        let path = writer.path.clone();
        for pets in [json!([a,b]),json!([b,a]),json!([null,a]),json!([])] {
            writer.append(&snapshot(&json!([{"myPets":pets,"account":"PRIVATE"}])).unwrap()).unwrap();
        }
        drop(writer);
        let input = fs::read_to_string(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert!(!input.contains("PRIVATE"));
        let mut rows = Vec::new();
        replay(input.as_bytes(), None, &mut rows).unwrap();
        let rows: Vec<Value> = String::from_utf8(rows).unwrap().lines().map(|s| serde_json::from_str(s).unwrap()).collect();
        assert_eq!(rows[0]["units"][0]["base"]["speed"],0);
        assert!(rows[0]["units"][1]["base"]["speed"].is_null());
        assert_eq!(rows[1]["units"][0]["hp"],7);
        assert_eq!(rows[2]["units"][0]["slot"],1);
        assert_eq!(rows[3]["units"],json!([]));
        let mut one = Vec::new();
        replay(input.as_bytes(),Some(2),&mut one).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&one).unwrap(),rows[1]);
    }

    #[test]
    fn rejects_bad_records() {
        for text in ["", "{", r#"{"seq":2,"version":1,"units":[]}"#,r#"{"seq":1,"version":2,"units":[]}"#,r#"{"seq":1,"version":1,"units":[{}]}"#] {
            assert!(replay(text.as_bytes(),None,io::sink()).is_err());
        }
    }

    #[test]
    fn panel_and_cli_keep_v1_numeric_fields_only() {
        let groups = json!([{"myPets":[{
            "raceId":11, "curHp":0, "maxHp":99, "name":"private",
            "maxBaseAbility":{"attack":42, "speed":"private"},
            "currAbility":{"attack":18, "speed":0}, "attrLevels":{"attack":-1},
            "instanceId":"private"
        }]}]);
        let cards = snapshot(&groups).unwrap();
        assert_eq!(cards[0]["curr"]["speed"], 0);
        assert_eq!(cards[0]["attrLevels"]["attack"], -1);
        assert_eq!(load_frames(groups.to_string().as_bytes()).unwrap(), vec![cards.clone()]);
        let event = frame(1, &cards).unwrap();
        assert_eq!(event, json!({"version":1,"seq":1,"units":[{
            "group":0,"slot":0,"raceId":11,"hp":0,"maxHp":99,
            "base":{"attack":42,"specialAttack":null,"defence":null,"specialDefence":null,"speed":null}
        }]}));
        let mut output = Vec::new();
        replay(event.to_string().as_bytes(), None, &mut output).unwrap();
        assert_eq!(load_frames(output.as_slice()).unwrap(), vec![event["units"].clone()]);
        let mut bad = event;
        bad["units"][0]["curr"] = json!({"attack":18});
        assert!(load_frames(bad.to_string().as_bytes()).is_err());
        assert!(replay(bad.to_string().as_bytes(), None, io::sink()).is_err());
    }

    #[test]
    fn legacy_cards_are_accepted_but_bad_versioned_records_are_rejected() {
        let cards = json!([{"raceId":17,"hp":0}]);
        for old in [cards.clone(), json!({"units":cards})] {
            assert_eq!(load_frames(old.to_string().as_bytes()).unwrap(), vec![cards.clone()]);
        }
        for invalid in [
            r#"{"version":2,"seq":1,"units":[]}"#,
            r#"{"seq":2,"units":[]}"#,
            r#"{"version":1,"units":[]}"#,
            r#"{"version":1,"seq":1,"units":[],"extra":0}"#,
            "{\"version\":1,\"seq\":1,\"units\":[]}\n{\"units\":[]}",
        ] {
            assert!(load_frames(invalid.as_bytes()).is_err());
            assert!(replay(invalid.as_bytes(), Some(1), io::sink()).is_err());
        }
    }
}
