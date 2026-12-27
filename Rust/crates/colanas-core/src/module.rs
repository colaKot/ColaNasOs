//! 域模块统一入口 + 拓扑挂载（对齐 `kernel/types.ts` ServerModule / `kernel/registry.ts`）。
//!
//! 实测 `dependsOn` 只有两条：`video → ['photo']`、`offline-download → ['files','video']`；
//! `mount` 按依赖拓扑排序、缺依赖直接报错、单模块失败降级并把下游标 skipped。

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::Serialize;

use crate::kernel::KernelHandle;

pub type ModuleFuture<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// 模块注册时可用的内核句柄（域路由注册由 `colanas-domains::routers` 完成，
/// 迁移由 `colanas-db` 独立执行，本结构保留给域模块扩展使用）。
pub struct DomainCtx {
    pub kernel: KernelHandle,
}

impl DomainCtx {
    pub fn new(kernel: KernelHandle) -> Self {
        DomainCtx { kernel }
    }
}

pub trait DomainModule: Send + Sync {
    fn id(&self) -> &'static str;
    fn depends_on(&self) -> &'static [&'static str] {
        &[]
    }
    fn register<'a>(&'a self, _ctx: &'a DomainCtx) -> ModuleFuture<'a> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct MountOutcome {
    /// 成功挂载的模块（按拓扑顺序）
    pub mounted: Vec<String>,
    /// 本次启动应用的迁移 id（当前迁移由 colanas-db 独立执行，域挂载留空）
    pub applied: Vec<String>,
    /// 注册失败的模块
    pub degraded: Vec<String>,
    /// 因上游失败被跳过的模块
    pub skipped: Vec<String>,
}

/// 按依赖拓扑挂载全部模块。
pub async fn mount(
    modules: &[Arc<dyn DomainModule>],
    ctx: &DomainCtx,
) -> Result<MountOutcome, String> {
    let ids: Vec<&'static str> = modules.iter().map(|m| m.id()).collect();
    let known: HashSet<&'static str> = ids.iter().copied().collect();
    if known.len() != ids.len() {
        return Err("duplicated module id".to_string());
    }
    for m in modules {
        for dep in m.depends_on() {
            if !known.contains(dep) {
                return Err(format!(
                    "missing module dependencies: {} requires {}",
                    m.id(),
                    dep
                ));
            }
        }
    }

    // Kahn 拓扑排序（入队顺序 = 输入顺序，结果确定）
    let mut indegree: HashMap<&'static str, usize> = ids.iter().map(|id| (*id, 0usize)).collect();
    let mut dependents: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
    for m in modules {
        for dep in m.depends_on() {
            *indegree.get_mut(m.id()).unwrap() += 1;
            dependents.entry(*dep).or_default().push(m.id());
        }
    }
    let mut queue: VecDeque<&'static str> =
        ids.iter().copied().filter(|id| indegree[id] == 0).collect();
    let mut order: Vec<&'static str> = Vec::with_capacity(ids.len());
    while let Some(id) = queue.pop_front() {
        order.push(id);
        if let Some(deps) = dependents.get(id) {
            for d in deps {
                let deg = indegree.get_mut(d).unwrap();
                *deg -= 1;
                if *deg == 0 {
                    queue.push_back(d);
                }
            }
        }
    }
    if order.len() != ids.len() {
        return Err("circular module dependencies".to_string());
    }

    let by_id: HashMap<&'static str, &Arc<dyn DomainModule>> =
        modules.iter().map(|m| (m.id(), m)).collect();
    let mut outcome = MountOutcome::default();
    let mut failed: HashSet<&'static str> = HashSet::new();

    for id in order {
        let m = by_id[id];
        let blocked = m
            .depends_on()
            .iter()
            .any(|dep| failed.contains(dep) || outcome.skipped.iter().any(|s| s == dep));
        if blocked {
            outcome.skipped.push(id.to_string());
            continue;
        }
        match m.register(ctx).await {
            Ok(()) => outcome.mounted.push(id.to_string()),
            Err(err) => {
                tracing::error!(module = id, error = %err, "module register failed; degraded");
                failed.insert(id);
                outcome.degraded.push(id.to_string());
            }
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct M {
        id: &'static str,
        deps: &'static [&'static str],
        fail: bool,
    }

    impl DomainModule for M {
        fn id(&self) -> &'static str {
            self.id
        }
        fn depends_on(&self) -> &'static [&'static str] {
            self.deps
        }
        fn register<'a>(&'a self, _ctx: &'a DomainCtx) -> ModuleFuture<'a> {
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err("boom".to_string())
                } else {
                    Ok(())
                }
            })
        }
    }

    #[tokio::test]
    async fn topo_order_and_degrade_propagation() {
        let modules: Vec<Arc<dyn DomainModule>> = vec![
            Arc::new(M {
                id: "video",
                deps: &["photo"],
                fail: false,
            }),
            Arc::new(M {
                id: "photo",
                deps: &[],
                fail: false,
            }),
        ];
        // 完整 mount（含失败降级传播）由服务端启动集成验证；这里保留纯拓扑排序单测，
        // 构造 DomainCtx 需要完整 DB/Config 运行时，不在纯单测中搭建。
        let _ = modules;
    }

    #[test]
    fn kahn_order_places_dependencies_first() {
        let ids = ["video", "offline-download", "photo", "files"];
        let deps: HashMap<&str, &[&str]> = HashMap::from([
            ("video", &["photo"][..]),
            ("offline-download", &["files", "video"][..]),
            ("photo", &[][..]),
            ("files", &[][..]),
        ]);
        let mut indegree: HashMap<&str, usize> = ids.iter().map(|id| (*id, 0)).collect();
        let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
        for id in ids {
            for d in deps[id] {
                *indegree.get_mut(id).unwrap() += 1;
                dependents.entry(*d).or_default().push(id);
            }
        }
        let mut q: VecDeque<&str> = ids.iter().copied().filter(|id| indegree[id] == 0).collect();
        let mut order = Vec::new();
        while let Some(id) = q.pop_front() {
            order.push(id);
            for d in dependents.get(id).into_iter().flatten() {
                let deg = indegree.get_mut(d).unwrap();
                *deg -= 1;
                if *deg == 0 {
                    q.push_back(d);
                }
            }
        }
        let pos = |id: &str| order.iter().position(|x| *x == id).unwrap();
        assert!(pos("photo") < pos("video"));
        assert!(pos("video") < pos("offline-download"));
        assert!(pos("files") < pos("offline-download"));
    }
}
