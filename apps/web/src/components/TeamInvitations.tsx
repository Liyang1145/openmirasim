import { Check, Copy, Link2, RefreshCw, X } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import { copyTextToClipboard, resolveShareableServerUrl, withInvite } from "../desktop/tauriBridge";
import { type TeamClient, type TeamInvites } from "../protocol/teamClient";
import { roleCanManage, type Role } from "../protocol/types";

const roleNames: Record<Role, string> = { owner: "所有者", admin: "管理员", member: "成员", viewer: "观察者" };
const roles: Role[] = ["viewer", "member", "admin", "owner"];
const dateTime = (time: number) => new Date(time).toLocaleString();

export function TeamInvitations({ api, serverUrl, role, revision }: {
  api: TeamClient; serverUrl: string; role: Role; revision: number;
}) {
  const [data, setData] = useState<TeamInvites | null>(null);
  const [issueRole, setIssueRole] = useState<Role>("member");
  const [hours, setHours] = useState(168);
  const [uses, setUses] = useState(1);
  const [approve, setApprove] = useState(true);
  const [fresh, setFresh] = useState<{
    invite: string;
    code: string;
    link: string;
    lanLinks: string[];
    isLanSubstituted: boolean;
    pair: string | null;
  } | null>(null);
  const [pairCopied, setPairCopied] = useState(false);
  const [copied, setCopied] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [reload, setReload] = useState(0);

  useEffect(() => {
    const controller = new AbortController();
    api.invites(controller.signal).then(setData).catch(err => {
      if (!controller.signal.aborted) setError(err instanceof Error ? err.message : "读取邀请失败");
    });
    return () => controller.abort();
  }, [api, revision, reload]);

  async function change(run: () => Promise<unknown>) {
    setBusy(true); setError("");
    try { await run(); setReload(value => value + 1); }
    catch (err) { setError(err instanceof Error ? err.message : "操作失败"); }
    finally { setBusy(false); }
  }
  function buildInviteLink(baseUrl: string, code: string): string {
    const link = new URL(baseUrl);
    link.search = "";
    link.hash = new URLSearchParams({ join: code }).toString();
    return link.href;
  }
  function issue(event: FormEvent) {
    event.preventDefault();
    void change(async () => {
      const item = await api.issueInvite({ role: issueRole, expires_in_hours: hours, max_uses: uses, requires_approval: approve });
      const resolved = await resolveShareableServerUrl(serverUrl);
      const link = buildInviteLink(resolved.url, item.code);
      const lanLinks = resolved.lanUrls.map(base => buildInviteLink(base, item.code));
      // Through a gateway the server has no address of its own to link to: hand out its
      // connection code with the invite inside instead.
      const pair = await api.connectCode().then(r => withInvite(r.code, item.code)).catch(() => null);
      setFresh({
        invite: item.invite.id,
        code: item.code,
        link,
        lanLinks,
        isLanSubstituted: resolved.isLanSubstituted,
        pair,
      });
      setCopied(false);
      setPairCopied(false);
    });
  }
  return <div className="team-settings" id="team-invitations">
    {error && <div className="error-banner" role="alert">{error}</div>}
    <section>
      <h3>生成邀请链接</h3>
      <form className="team-form" onSubmit={issue}>
        <div className="team-form-grid">
          <label>加入身份<select id="invite-role" className="select" value={issueRole} onChange={e => setIssueRole(e.target.value as Role)}>
            {roles.filter(r => roleCanManage(role, r)).map(r => <option value={r} key={r}>{roleNames[r]}</option>)}
          </select></label>
          <label>有效时间（小时）<input className="input" type="number" min="1" max="720" required value={hours || ""} onChange={e => setHours(e.target.valueAsNumber)} /></label>
          <label>可加入人数<input className="input" type="number" min="1" max="30" required value={uses || ""} onChange={e => setUses(e.target.valueAsNumber)} /></label>
        </div>
        <label className="team-check"><input type="checkbox" checked={approve} onChange={e => setApprove(e.target.checked)} />加入前需要管理员批准</label>
        <button className="btn btn-primary" disabled={busy}><Link2 size={15} />生成邀请链接</button>
      </form>
      {fresh && <div className="team-invite-link">
        <label>{fresh.isLanSubstituted ? "新邀请链接（局域网地址）" : "新邀请链接"}<input aria-label="新邀请链接" className="input input-mono" readOnly value={fresh.link} onFocus={e => e.target.select()} /></label>
        <button className="btn btn-sm" onClick={async () => {
          if (await copyTextToClipboard(fresh.link)) { setCopied(true); }
          else { setError("浏览器无法访问剪贴板，请选中链接后复制。"); }
        }}>{copied ? <Check size={14} /> : <Copy size={14} />}{copied ? "已复制" : "复制链接"}</button>
        {fresh.lanLinks.length > 1 && <div className="team-actions">
          {fresh.lanLinks.map(candidate => {
            const label = candidate.replace(/^https?:\/\//i, "").split("#")[0];
            return <button
              key={candidate}
              type="button"
              className={`btn btn-sm${fresh.link === candidate ? " btn-primary" : ""}`}
              onClick={() => { setFresh(prev => prev ? { ...prev, link: candidate } : prev); setCopied(false); }}
            >{label}</button>;
          })}
        </div>}
        {fresh.pair && <>
          <label>连接码邀请（经网关，在桌面端粘贴）<input aria-label="连接码邀请" id="invite-pair-code" className="input input-mono" readOnly value={fresh.pair} onFocus={e => e.target.select()} /></label>
          <button className="btn btn-sm" onClick={async () => {
            if (await copyTextToClipboard(fresh.pair ?? "")) { setPairCopied(true); }
            else { setError("浏览器无法访问剪贴板，请选中连接码后复制。"); }
          }}>{pairCopied ? <Check size={14} /> : <Copy size={14} />}{pairCopied ? "已复制" : "复制连接码"}</button>
        </>}
        <small>
          {fresh.isLanSubstituted
            ? "已自动替换为当前局域网地址，同网段手机和电脑可直接打开。离开此页后，完整链接将不再显示。"
            : /^https?:\/\/(127\.0\.0\.1|localhost|\[::1\])(?::|\/|$)/i.test(fresh.link) && !fresh.pair
              ? "当前链接为本机回环地址，其他设备无法直接访问；如需跨设备邀请请开启局域网共享或配置网关。离开此页后，完整链接将不再显示。"
              : "离开此页后，完整链接将不再显示。"}
        </small>
      </div>}
    </section>
    <section>
      <div className="team-section-title"><h3>待审批的申请</h3>
        <button className="icon-btn" aria-label="刷新加入申请" onClick={() => setReload(n => n + 1)}><RefreshCw size={14} /></button>
      </div>
      {data?.requests.map(request => <div key={request.id} className="team-list-line">
        <div><strong>{request.display_name}</strong><small>{roleNames[request.role]} · {dateTime(request.created_at)}</small></div>
        <div className="team-actions">
          <button className="btn btn-sm" disabled={busy} onClick={() => void change(() => api.decideJoin(request.id, false))}><X size={13} />拒绝</button>
          <button className="btn btn-primary btn-sm" disabled={busy} onClick={() => void change(() => api.decideJoin(request.id, true))}><Check size={13} />批准</button>
        </div>
      </div>)}
      {(!data || !data.requests.length) && <p className="team-muted">{data ? "暂无待审批申请" : "正在读取申请…"}</p>}
    </section>
    <section><h3>已发出的邀请</h3>
      {data?.invites.map(invite => {
        const state = invite.revoked_at ? "已撤销" : Date.now() >= invite.expires_at ? "已到期" : invite.uses >= invite.max_uses ? "已用完" : "有效";
        return <div className="team-list-line" key={invite.id}>
          <div><strong>{roleNames[invite.role]} · {invite.requires_approval ? "需要批准" : "直接加入"}</strong>
            <small>{invite.uses}/{invite.max_uses} 人已加入 · {dateTime(invite.expires_at)} 到期</small></div>
          <div className="team-actions"><span className="chip">{state}</span>{state === "有效" && <button className="btn btn-sm" disabled={busy} onClick={() => void change(async () => {
            await api.revokeInvite(invite.id); if (fresh?.invite === invite.id) setFresh(null);
          })}>撤销</button>}</div>
        </div>;
      })}
      {data && !data.invites.length && <p className="team-muted">还没有邀请链接</p>}
    </section>
  </div>;
}
