import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const source = (path) => readFile(new URL(path, import.meta.url), "utf8");

test("engine discovery command is implemented and registered on both platforms", async () => {
  const [api, windows, linux] = await Promise.all([
    source("../../src/api.ts"),
    source("../../src-tauri/src/lib.rs"),
    source("../../src-tauri/src/linux_gui.rs"),
  ]);

  assert.match(api, /bench_engine_status/);
  assert.match(windows, /fn bench_engine_status\(/);
  assert.match(windows, /bench_engine_status,/);
  assert.match(linux, /fn bench_engine_status\(/);
  assert.match(linux, /generate_handler!\[[\s\S]*?bench_engine_status/);
});

test("shared Linux search and history commands are registered and backed by platform data", async () => {
  const [api, linux, windows, types, history] = await Promise.all([
    source("../../src/api.ts"),
    source("../../src-tauri/src/linux_gui.rs"),
    source("../../src-tauri/src/lib.rs"),
    source("../../src/types.ts"),
    source("../../src-tauri/src/history.rs"),
  ]);

  assert.match(api, /search: \(q\) => invoke\("search"/);
  assert.match(api, /diskHistory: \(t\) => invoke<DiskHistoryResult>\("disk_history"/);
  assert.match(api, /sysProcHistory: \(name, from, to\) => invoke\("sys_proc_history"/);
  assert.match(linux, /fn search\(ctx: State<'_, Ctx>, q: String\)/);
  assert.match(linux, /history::sys_proc_history\(&db, &name, from, to\)/);
  assert.match(linux, /async fn disk_history\(ctx: State<'_, Ctx>, t: u64\) -> Result<history::DiskHistoryResponse<Vec<crate::linux_disk::DiskHistoryFrame>>, String>/);
  assert.match(linux, /history::disk_rows\(&db, sec\.saturating_sub\(119\), sec\)/);
  assert.match(linux, /DiskHistoryResponse::Unsupported/);
  assert.match(linux, /DiskHistoryResponse::Available/);
  assert.match(linux, /spawn_disk_history_sampler/);
  assert.match(linux, /history::Msg::Disk\(rows\)/);
  assert.match(windows, /async fn disk_history\(ctx: State<'_, Ctx>, t: u64\) -> Result<history::DiskHistoryResponse<Vec<disk::DiskFrame>>, String>/);
  assert.match(windows, /DiskHistoryResponse::Unsupported/);
  assert.match(windows, /DiskHistoryResponse::Available/);
  assert.match(types, /status: "unsupported"/);
  assert.match(types, /status: "available"/);
  assert.match(types, /samples: DiskFrame\[\]/);
  assert.match(history, /pub enum DiskHistoryResponse<T>/);
  assert.match(
    linux,
    /generate_handler!\[[\s\S]*?disk_history[\s\S]*?search[\s\S]*?sys_proc_history/,
  );
});

test("every frontend Tauri command is registered on its supported platform", async () => {
  const [api, assistantApi, cellHost, main, windows, linux] = await Promise.all([
    source("../../src/api.ts"),
    source("../../src/assistantApi.ts"),
    source("../../src/CellHost.tsx"),
    source("../../src/main.tsx"),
    source("../../src-tauri/src/lib.rs"),
    source("../../src-tauri/src/linux_gui.rs"),
  ]);
  const commandSources = `${api}\n${assistantApi}\n${cellHost}\n${main}`;
  const invoked = new Set(
    [...commandSources.matchAll(/invoke(?:<[^>]+>)?\("([a-z0-9_]+)"/g)].map((match) => match[1]),
  );
  const handlers = (rust) => {
    const body = rust.match(/generate_handler!\[([\s\S]*?)\]/)?.[1];
    assert.ok(body, "Tauri invoke handler must be present");
    return new Set([...body.matchAll(/(?:^|[:,\s])([a-z][a-z0-9_]*)\s*(?=,|$)/gm)].map((match) => match[1]));
  };
  const windowsCommands = handlers(windows);
  const linuxCommands = handlers(linux);
  const linuxOnly = new Set(["block_disks", "display_autostart_get", "display_autostart_set", "linux_disk_snapshot", "linux_gpu_adapters", "linux_gpu_snapshot", "linux_memory_snapshot"]);
  const windowsOnly = new Set(["bypassio_state", "ds_probe", "change_sector_size", "secure_erase", "format_markers", "install_pawnio", "offline_notices", "relaunch_admin", "sector_change_state", "ui_log", "verify_and_bring_online"]);

  for (const command of invoked) {
    assert.ok(windowsCommands.has(command) || linuxOnly.has(command), `Windows command ${command} is unregistered`);
    assert.ok(linuxCommands.has(command) || windowsOnly.has(command), `Linux command ${command} is unregistered`);
  }
});
