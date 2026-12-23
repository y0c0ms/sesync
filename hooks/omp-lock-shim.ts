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
    const claim = call("turn_start", ctx);
    if (claim?.status !== 2) return; // claimed, or no lock tool: fail open
    const [who, pid] = claim.stdout.trim().split(" ");
    // The bridge claims a conversation before it types a phone's prompt into this pane, and holds the claim for the turn.
    if (who === "phone") return;
    ctx.ui?.notify?.(
      `sesync: ${who} (pid ${pid}) is writing this conversation, so this turn was stopped. Finish the turn there first.`, "error");
    ctx.abort();
  });
  pi.on("turn_end", (_e: any, ctx: any) => call("turn_end", ctx));
  // An assistant message ending releases the lock even if turn_end is late.
  pi.on("message_end", (e: any, ctx: any) =>
    call("message_end", ctx, JSON.stringify({ message: { role: e?.message?.role } })));
  // A run that will auto-retry keeps the lock; the hook decides from willContinue.
  pi.on("agent_end", (e: any, ctx: any) =>
    call("agent_end", ctx, JSON.stringify({ willContinue: !!e?.willContinue })));
  pi.on("session_shutdown", (_e: any, ctx: any) => call("session_shutdown", ctx));
}
