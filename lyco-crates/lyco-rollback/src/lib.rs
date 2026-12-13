//! Lyco 对话级版本快照与一键回退引擎。
//!
//! 优先检测并使用 `jj`（Jujutsu）记录无冲突工作区快照；
//! 当仓库未初始化 `jj` 或本机未安装 `jj` 时，自动优雅降级到 `git`
//! （使用独立 ref/commit 快照，不污染正常开发分支的远程推送历史）。

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use serde::Deserialize;
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RollbackError {
    #[error("目录 '{0}' 既不是 jj 仓库也不是 git 仓库")]
    NotAVcsRepo(String),

    #[error("外部命令 '{program}' 执行失败: {detail}")]
    CommandFailed { program: String, detail: String },

    #[error("无法启动外部命令 '{program}': {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
}

/// 底层版本控制引擎。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VcsBackend {
    Jj,
    Git,
}

/// 单轮对话对应的工作区快照记录（≤4 字段）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TurnSnapshot {
    pub turn_id: String,
    pub summary: String,
    pub backend: VcsBackend,
    pub revision: String,
}

/// 对话快照管理器（绑定到某个工作目录）。
#[derive(Debug, Clone)]
pub struct RollbackManager {
    repo_root: PathBuf,
    backend: VcsBackend,
}

impl RollbackManager {
    /// 自动探测工作区的版本控制后端（优先 `jj`，次选 `git`）。
    pub fn detect(repo_root: &Path) -> Result<Self, RollbackError> {
        if repo_root.join(".jj").exists() && tool_available("jj") {
            return Ok(Self {
                repo_root: repo_root.to_path_buf(),
                backend: VcsBackend::Jj,
            });
        }
        if repo_root.join(".git").exists() && tool_available("git") {
            return Ok(Self {
                repo_root: repo_root.to_path_buf(),
                backend: VcsBackend::Git,
            });
        }
        Err(RollbackError::NotAVcsRepo(repo_root.display().to_string()))
    }

    pub fn backend(&self) -> VcsBackend {
        self.backend
    }

    fn snapshot_turn_message(turn_id: &str, summary: &str) -> String {
        format!(
            "lyco-turn({turn_id}): {summary}\n\nCo-authored-by: Lyco bot <lilyco42ovo@gmail.com>"
        )
    }

    /// 为当前对话轮次创建可回退快照。
    pub fn snapshot_turn(
        &self,
        turn_id: &str,
        summary: &str,
    ) -> Result<TurnSnapshot, RollbackError> {
        let message = Self::snapshot_turn_message(turn_id, summary);
        let revision = match self.backend {
            VcsBackend::Jj => self.snapshot_jj(&message)?,
            VcsBackend::Git => self.snapshot_git(&message)?,
        };
        Ok(TurnSnapshot {
            turn_id: turn_id.to_string(),
            summary: summary.to_string(),
            backend: self.backend,
            revision,
        })
    }

    /// 回退工作区到指定快照 revision。
    pub fn rollback_to(&self, revision: &str) -> Result<(), RollbackError> {
        match self.backend {
            VcsBackend::Jj => {
                self.run("jj", &["restore", "--from", revision])?;
                Ok(())
            }
            VcsBackend::Git => {
                // 从快照提交对象恢复工作区与暂存区（兼容独立 stash/commit SHA）
                self.run("git", &["checkout", revision, "--", "."])?;
                Ok(())
            }
        }
    }

    fn snapshot_jj(&self, message: &str) -> Result<String, RollbackError> {
        self.run("jj", &["describe", "-m", message])?;
        let rev = self.run("jj", &["log", "-r", "@", "--no-graph", "-T", "change_id"])?;
        self.run("jj", &["new"])?;
        Ok(rev.trim().to_string())
    }

    fn snapshot_git(&self, message: &str) -> Result<String, RollbackError> {
        // 先用临时索引写入 tree，再生成独立 commit 对象，不移动用户当前 HEAD 分支指针！
        let tmp_index = self.repo_root.join(".git").join("lyco-snapshot.index");
        let tmp_index_str = tmp_index.to_string_lossy().to_string();

        let _ = std::fs::remove_file(&tmp_index);
        self.run_with_env("git", &["add", "-A"], "GIT_INDEX_FILE", &tmp_index_str)?;
        let tree = self.run_with_env("git", &["write-tree"], "GIT_INDEX_FILE", &tmp_index_str)?;
        let _ = std::fs::remove_file(&tmp_index);

        let tree_sha = tree.trim();
        let parent = self.run("git", &["rev-parse", "--verify", "HEAD"]).ok();
        let sha = match parent.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(head) => self.run("git", &["commit-tree", tree_sha, "-p", head, "-m", message])?,
            None => self.run("git", &["commit-tree", tree_sha, "-m", message])?,
        };
        Ok(sha.trim().to_string())
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<String, RollbackError> {
        let output = Command::new(program)
            .args(args)
            .current_dir(&self.repo_root)
            .output()
            .map_err(|source| RollbackError::Spawn {
                program: program.to_string(),
                source,
            })?;
        decode_output(program, output)
    }

    fn run_with_env(
        &self,
        program: &str,
        args: &[&str],
        key: &str,
        val: &str,
    ) -> Result<String, RollbackError> {
        let output = Command::new(program)
            .args(args)
            .env(key, val)
            .current_dir(&self.repo_root)
            .output()
            .map_err(|source| RollbackError::Spawn {
                program: program.to_string(),
                source,
            })?;
        decode_output(program, output)
    }
}

fn decode_output(program: &str, output: std::process::Output) -> Result<String, RollbackError> {
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(RollbackError::CommandFailed {
            program: program.to_string(),
            detail: stderr,
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;
    use std::time::UNIX_EPOCH;

    fn make_temp_git_repo() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lyco-rollback-test-{nanos}"));
        std::fs::create_dir_all(&dir).expect("mkdir");
        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@lyco.local"],
            vec!["config", "user.name", "Lyco Test"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&dir)
                .status()
                .expect("git init");
            assert!(status.success());
        }
        dir
    }

    #[test]
    fn git_snapshot_and_rollback_restores_previous_turn_without_moving_head() {
        let dir = make_temp_git_repo();
        let file = dir.join("main.rs");
        std::fs::write(&file, "fn main() { println!(\"v1\"); }\n").expect("write v1");
        let _ = Command::new("git")
            .args(["add", "."])
            .current_dir(&dir)
            .status();
        let _ = Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(&dir)
            .status();

        let mgr = RollbackManager::detect(&dir).expect("detect git");
        assert_eq!(mgr.backend(), VcsBackend::Git);

        let snap1 = mgr.snapshot_turn("t1", "before agent edit").expect("snap1");
        std::fs::write(&file, "fn main() { println!(\"broken v2\"); }\n").expect("write v2");
        assert!(
            std::fs::read_to_string(&file)
                .expect("read")
                .contains("broken v2")
        );

        mgr.rollback_to(&snap1.revision).expect("rollback to snap1");
        assert_eq!(
            std::fs::read_to_string(&file).expect("read restored"),
            "fn main() { println!(\"v1\"); }\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_repo_returns_structured_error() {
        let dir = std::env::temp_dir().join("lyco-not-a-repo-dir");
        let _ = std::fs::create_dir_all(&dir);
        assert!(matches!(
            RollbackManager::detect(&dir),
            Err(RollbackError::NotAVcsRepo(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
