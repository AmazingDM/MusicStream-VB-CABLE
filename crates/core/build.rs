//! Generate typed, embedded messages. Rust checks each translated format string.
use std::{collections::BTreeMap, env, fmt::Write, fs, path::PathBuf};

// A normal JSON map silently overwrites earlier translations with the same key.
struct Messages;
impl<'de> serde::de::Visitor<'de> for Messages {
    type Value = BTreeMap<String, String>;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object with unique message keys")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut messages = Self::Value::new();
        while let Some((key, text)) = map.next_entry::<String, String>()? {
            if messages.contains_key(&key) {
                return Err(serde::de::Error::custom(format!(
                    "duplicate translation key {key}"
                )));
            }
            messages.insert(key, text);
        }
        Ok(messages)
    }
}

fn read(tag: &str) -> BTreeMap<String, String> {
    use serde::de::Deserializer;
    let path = format!("locales/{tag}.json");
    println!("cargo:rerun-if-changed={path}");
    let json = fs::read_to_string(&path).unwrap();
    let mut de = serde_json::Deserializer::from_str(&json);
    let entries = de
        .deserialize_map(Messages)
        .unwrap_or_else(|e| panic!("{path}: {e}"));
    de.end().unwrap_or_else(|e| panic!("{path}: {e}"));
    entries
}

fn main() {
    let zh = read("zh-CN");
    let en = read("en-US");
    let mut variants = String::new();
    let mut arms = String::new();
    let mut functions = String::new();
    for key in zh.keys().chain(en.keys()) {
        assert!(
            zh.contains_key(key) && en.contains_key(key),
            "missing translation for {key}"
        );
    }
    for (key, cn) in &zh {
        let us = &en[key];
        assert!(
            !cn.trim().is_empty() && !us.trim().is_empty(),
            "empty translation for {key}"
        );
        let n = cn.matches("{}").count();
        assert_eq!(
            n,
            us.matches("{}").count(),
            "placeholder mismatch for {key}"
        );
        if n == 0 {
            writeln!(variants, "{key},").unwrap();
            if cn == us {
                writeln!(arms, "Msg::{key} => {cn:?},").unwrap();
            } else {
                writeln!(
                    arms,
                    "Msg::{key} => if chinese {{ {cn:?} }} else {{ {us:?} }},"
                )
                .unwrap();
            }
        } else {
            let args = (0..n).map(|i| format!("a{i}")).collect::<Vec<_>>();
            let params = args
                .iter()
                .map(|a| format!("{a}:impl std::fmt::Display"))
                .collect::<Vec<_>>()
                .join(",");
            let values = args.join(",");
            writeln!(functions,"pub fn {key}({params})->String{{if is_chinese(){{format!({cn:?},{values})}}else{{format!({us:?},{values})}}}}").unwrap();
        }
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("messages.rs");
    fs::write(
        out,
        format!(
            "#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Msg{{{variants}}}
    pub fn tr(id:Msg)-> &'static str{{let chinese=is_chinese();match id{{{arms}}}}}
    {functions}"
        ),
    )
    .unwrap();
}
