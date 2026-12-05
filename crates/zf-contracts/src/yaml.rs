//! 基于 `yaml-rust` 的 YAML <-> Serde 双向转换层。

use serde::{de::DeserializeOwned, Serialize};
use thiserror::Error;
use yaml_rust::{Yaml, YamlEmitter, YamlLoader};

#[derive(Debug, Error)]
pub enum YamlError {
    #[error("YAML 解析失败: {0}")]
    Parse(String),
    #[error("YAML 必须包含且仅包含一个文档")]
    DocumentCount,
    #[error("不支持的非字符串 YAML 映射键")]
    NonStringKey,
    #[error("JSON/YAML 转换失败: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("YAML 序列化输出失败: {0}")]
    Emit(String),
}

pub fn from_yaml_str<T: DeserializeOwned>(input: &str) -> Result<T, YamlError> {
    let docs = YamlLoader::load_from_str(input).map_err(|e| YamlError::Parse(e.to_string()))?;
    if docs.len() != 1 {
        return Err(YamlError::DocumentCount);
    }
    let val = yaml_to_json(&docs[0])?;
    Ok(serde_json::from_value(val)?)
}

pub fn to_yaml_string<T: Serialize>(value: &T) -> Result<String, YamlError> {
    let json = serde_json::to_value(value)?;
    let yaml = json_to_yaml(&json);
    let mut out = String::new();
    let mut emitter = YamlEmitter::new(&mut out);
    emitter
        .dump(&yaml)
        .map_err(|e| YamlError::Emit(format!("{e:?}")))?;
    Ok(out.strip_prefix("---\n").unwrap_or(&out).to_string())
}

pub fn yaml_to_json(yaml: &Yaml) -> Result<serde_json::Value, YamlError> {
    match yaml {
        Yaml::Null | Yaml::BadValue => Ok(serde_json::Value::Null),
        Yaml::Boolean(b) => Ok(serde_json::Value::Bool(*b)),
        Yaml::Integer(i) => Ok(serde_json::Value::Number((*i).into())),
        Yaml::Real(s) => {
            if let Ok(f) = s.parse::<f64>() {
                if let Some(n) = serde_json::Number::from_f64(f) {
                    return Ok(serde_json::Value::Number(n));
                }
            }
            Ok(serde_json::Value::String(s.clone()))
        }
        Yaml::String(s) => Ok(serde_json::Value::String(s.clone())),
        Yaml::Array(arr) => {
            let mut items = Vec::with_capacity(arr.len());
            for item in arr {
                items.push(yaml_to_json(item)?);
            }
            Ok(serde_json::Value::Array(items))
        }
        Yaml::Hash(map) => {
            let mut obj = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let key = match k {
                    Yaml::String(s) => s.clone(),
                    Yaml::Integer(i) => i.to_string(),
                    Yaml::Boolean(b) => b.to_string(),
                    _ => return Err(YamlError::NonStringKey),
                };
                obj.insert(key, yaml_to_json(v)?);
            }
            Ok(serde_json::Value::Object(obj))
        }
        Yaml::Alias(_) => Err(YamlError::Parse("不支持未展开的 YAML 别名".into())),
    }
}

fn json_to_yaml(val: &serde_json::Value) -> Yaml {
    match val {
        serde_json::Value::Null => Yaml::Null,
        serde_json::Value::Bool(b) => Yaml::Boolean(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Yaml::Integer(i)
            } else {
                Yaml::Real(n.to_string())
            }
        }
        serde_json::Value::String(s) => Yaml::String(s.clone()),
        serde_json::Value::Array(arr) => Yaml::Array(arr.iter().map(json_to_yaml).collect()),
        serde_json::Value::Object(map) => {
            let mut hash = yaml_rust::yaml::Hash::new();
            for (k, v) in map {
                hash.insert(Yaml::String(k.clone()), json_to_yaml(v));
            }
            Yaml::Hash(hash)
        }
    }
}
