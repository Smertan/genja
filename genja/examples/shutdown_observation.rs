//! Observe bounded shutdown while a local task keeps running.

use genja::genja_core::inventory::{BaseBuilderHost, Host, Hosts, Inventory};
use genja::genja_core::task::{HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess};
use genja::{Genja, genja_task};
use std::{error::Error, time::Duration};

struct SlowTask;

#[genja_task(name = "slow_task")]
impl SlowTask {
    async fn start_async(
        &self,
        _: &Host,
        _: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        tokio::time::sleep(Duration::from_secs(120)).await;
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut hosts = Hosts::new();
    hosts.add_host("router1", Host::builder().hostname("192.0.2.1").build());
    let genja = Genja::from_inventory(Inventory::builder().hosts(hosts).build());
    let pool = genja.inventory()?.managed_connections().clone();

    let task_runtime = genja.clone();
    let invocation = tokio::spawn(async move { task_runtime.run_task_async(SlowTask, 0).await });

    // Request shutdown thirty seconds after launching the invocation.
    tokio::time::sleep(Duration::from_secs(30)).await;
    let shutdown = pool.request_shutdown(Duration::from_secs(5))?;
    let report = shutdown.wait().await;
    println!(
        "shutdown={} complete={}",
        report.shutdown_id,
        report.is_successful()
    );
    println!("pending tasks: {:?}", report.pending_tasks);

    // This separate wait deliberately keeps the runtime alive for the task.
    // It is outside the five-second shutdown observation interval.
    let run = invocation.await??;
    println!(
        "passed hosts: {}",
        run.task_results()[0].passed_hosts().len()
    );
    Ok(())
}
