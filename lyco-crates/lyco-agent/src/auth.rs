//! 凭据解析器：优先读取环境变量，其次安全读取 `~/.dsh/.credentials.yaml` 或 `~/.config/lyco/credentials.toml`。
//! 严禁把明文密钥打印到日志或终端。

use std::path::{Path, PathBuf};

/// 按优先级查找 `dev.lain42.top/relay/v1` 可用的 API Key。
pub fn resolve_api_key(override_key: Option<&str>) -> Option<String> {
    if let Some(k) = override_key.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(k.to_string());
    }
    for env_name in ["DEVLAIN42_API_KEY", "LYCO_API_KEY", "LAIN42_API_KEY"] {
        if let Ok(val) = std::env::var(env_name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    let home = std::env::var("HOME").ok()?;
    let candidates = [
        PathBuf::from(&home).join(".config/lyco/credentials.env"),
        PathBuf::from(&home).join(".dsh/.credentials.yaml"),
    ];
    for path in candidates {
        for key_name in ["DEVLAIN42_API_KEY", "LYCO_API_KEY", "LAIN42_API_KEY"] {
            if let Some(found) = lookup_key_in_file(&path, key_name) {
                return Some(found);
            }
        }
    }
    None
}

fn lookup_key_in_file(path: &Path, key_name: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let rest = trimmed
            .strip_prefix(key_name)
            .and_then(|r| r.trim_start().strip_prefix(':').or_else(|| r.trim_start().strip_prefix('=')));
        if let Some(raw_val) = rest {
            let clean = raw_val
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_yaml_and_env_style_credentials() {
        let dir = std::env::temp_dir().join("lyco-auth-test");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("creds.yaml");
        std::fs::write(&file, "DEVLAIN42_API_KEY: 'sk-l42-demo123'\n").expect("write");
        assert_eq!(
            lookup_key_in_file(&file, "DEVLAIN42_API_KEY").as_deref(),
            Some("sk-l42-demo123")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
