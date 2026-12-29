// omp extension: forwards turn events to the sesync-lock hook, and stops a turn whose claim is refused. The lock rules are in
// sesync-lock/src/main.rs (hook).
import { spawnSync } from "node:child_process";
export default function (pi: any): void {
  const hs = process.env.SESYNC_LOCK ?? "sesync-lock";
  // The harness name in the lock: omp by default; Pi-based harnesses (spidair) set SESYNC_HARNESS.
  const harness = process.env.SESYNC_HARNESS ?? "omp";
  const id = (ctx: any): string => {
    const file: string = ctx?.sessionManager?.getSessionFile?.() ?? "";
    return file.match(/_([0-9a-f-]{36})\.jsonl$/i)?.[1] ?? "";
  };
  const call = (ev: string, ctx: any, body = "{}") => {
    const sid = id(ctx);
    if (!sid) return;
    return spawnSync(hs, ["hook", ev, harness, "--pid", String(process.pid), "--session", sid], { input: body, encoding: "utf8" });
  };
  pi.on("turn_start", (_e: any, ctx: any) => {
    let claim = call("turn_start", ctx);
    // The daemon, a cleanup and the TUI hold a claim for a moment (one write): wait for them, a harness is refused at once.
    for (let tries = 0; tries < 40 && claim?.status === 2 && /^(daemon|cleanup|tui) /.test(claim.stdout); tries++) {
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 250);
      claim = call("turn_start", ctx);
    }
    if (claim?.status !== 2) return; // claimed, or no lock tool: fail open
    const [who, pid, pane] = claim.stdout.trim().split(" ");
    // The bridge claims a conversation before it types a phone's prompt into one pane, and holds the claim for the turn.
    if (who === "phone" && pane && pane === process.env.HERDR_PANE_ID) return;
    ctx.ui?.notify?.(
      `sesync: ${who} (pid ${pid}) is writing this conversation, so this turn was stopped. Finish the turn there first.`, "error");
    ctx.abort();
  });
  // The claim is held for the whole run; a run that will auto-retry keeps it, which the hook decides from willContinue.
  pi.on("agent_end", (e: any, ctx: any) =>
    call("agent_end", ctx, JSON.stringify({ willContinue: !!e?.willContinue })));
  pi.on("session_shutdown", (_e: any, ctx: any) => call("session_shutdown", ctx));
}
