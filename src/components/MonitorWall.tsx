import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  monitorFocus, monitorList, monitorSetFullscreen, monitorSetPin, monitorSync,
  type MonitorInstance, type TileRect,
} from '../api/monitor';
import { listAccounts } from '../api/accounts';
import { joinGame } from '../api/game';
import { getRecentPlaceIds } from '../api/presets';
import { useGameNames } from '../hooks/useGameNames';
import { getSettings } from '../api/settings';
import type { AccountView } from '../types/account';
import './MonitorWall.css';

/**
 * Live Monitor: account roster on the left, live screens on the right.
 *
 * Each screen is a DWM thumbnail of a Roblox window that Windows draws *on
 * top of* this page at the rect we report (syncTiles). So nothing HTML may sit
 * over a screen, the grid never scrolls, and every layout change is re-synced.
 * The backend crops the source to the screen's shape, so there are no bars.
 */

const FOOTER_PX = 42; // footer + card border
const GAP_PX = 14;
const POLL_MS = 2000;
const ACCOUNTS_MS = 30000;

type Filter = 'running' | 'offline' | 'all';

/** Columns and card width that show n screens as large as possible in a box. */
function fitGrid(n: number, w: number, h: number, aspect: number): { cols: number; width: number } {
  let best = { cols: 1, width: 0 };
  for (let cols = 1; cols <= Math.max(1, n); cols++) {
    const rows = Math.ceil(n / cols);
    const byWidth = (w - GAP_PX * (cols - 1)) / cols;
    const byHeight = ((h - GAP_PX * (rows - 1)) / rows - FOOTER_PX) * aspect;
    const width = Math.floor(Math.min(byWidth, byHeight));
    if (width > best.width) best = { cols, width };
  }
  return best;
}

/** The most common window shape, so every card can match its client exactly. */
function typicalAspect(instances: MonitorInstance[]): number {
  const ratios = instances.filter(i => i.client_w > 0 && i.client_h > 0).map(i => i.client_w / i.client_h).sort((a, b) => a - b);
  return ratios.length ? ratios[Math.floor(ratios.length / 2)] : 16 / 9;
}

const nameOf = (i: MonitorInstance) => (i.username ? `@${i.username}` : `PID ${i.pid}`);
const monogram = (name: string) => name.replace(/^@/, '').slice(0, 2).toUpperCase();

function hueOf(text: string) {
  let h = 0;
  for (const ch of text) h = (h * 31 + ch.charCodeAt(0)) % 360;
  return h;
}

export function MonitorWall() {
  const [instances, setInstances] = useState<MonitorInstance[]>([]);
  const [accounts, setAccounts] = useState<AccountView[]>([]);
  const [filter, setFilter] = useState<Filter>('running');
  const [query, setQuery] = useState('');
  const [placeId, setPlaceId] = useState('');
  const placeNum = Number(placeId) || null;
  const placeGame = useGameNames([placeNum], 400)(placeNum);
  const [launching, setLaunching] = useState<string | null>(null);
  const [selected, setSelected] = useState<number | null>(null);
  const [box, setBox] = useState({ w: 0, h: 0 });
  const [pinned, setPinned] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);

  const gridRef = useRef<HTMLDivElement>(null);
  const screens = useRef(new Map<number, HTMLButtonElement>());
  const lastSync = useRef('');

  useEffect(() => {
    getSettings().then(s => { document.documentElement.dataset.theme = s.theme; }).catch(() => {});
    getRecentPlaceIds().then(r => { if (r[0]) setPlaceId(p => p || r[0].value); }).catch(() => {});
  }, []);

  useEffect(() => {
    if (!status) return;
    const t = window.setTimeout(() => setStatus(null), 5000);
    return () => window.clearTimeout(t);
  }, [status]);

  const refresh = useCallback(async () => {
    try {
      const snap = await monitorList();
      setInstances(snap.instances);
      lastSync.current = ''; // windows may have resized: re-crop
    } catch (err) {
      setStatus(`Refresh failed: ${String(err)}`);
    } finally {
      setLoaded(true);
    }
  }, []);

  const loadAccounts = useCallback(() => {
    listAccounts().then(setAccounts).catch(err => setStatus(`Could not load accounts: ${String(err)}`));
  }, []);

  useEffect(() => {
    const first = window.setTimeout(() => { refresh(); loadAccounts(); }, 0);
    const poll = window.setInterval(refresh, POLL_MS);
    const acc = window.setInterval(loadAccounts, ACCOUNTS_MS);
    return () => { window.clearTimeout(first); window.clearInterval(poll); window.clearInterval(acc); };
  }, [refresh, loadAccounts]);

  // Known accounts by name, then clients RAM didn't launch by start time.
  const live = useMemo(() => [...instances].sort((a, b) => {
    if (!!a.username !== !!b.username) return a.username ? -1 : 1;
    if (a.username && b.username) return a.username.localeCompare(b.username);
    return a.started_ms - b.started_ms;
  }), [instances]);

  const runningByAccount = useMemo(() => {
    const m = new Map<string, MonitorInstance>();
    for (const i of instances) if (i.account_id) m.set(i.account_id, i);
    return m;
  }, [instances]);

  const offlineCount = accounts.filter(a => !runningByAccount.has(a.id)).length;
  const roster = useMemo(() => {
    const q = query.trim().toLowerCase();
    return accounts
      .filter(a => {
        const running = runningByAccount.has(a.id);
        if (filter === 'running' && !running) return false;
        if (filter === 'offline' && running) return false;
        return !q || a.username.toLowerCase().includes(q) || (a.alias ?? '').toLowerCase().includes(q);
      })
      .sort((a, b) => Number(runningByAccount.has(b.id)) - Number(runningByAccount.has(a.id)) || a.username.localeCompare(b.username));
  }, [accounts, runningByAccount, filter, query]);

  const aspect = typicalAspect(instances);
  const grid = fitGrid(live.length, box.w, box.h, aspect);

  // Report each non-minimized screen's rect (physical px) to the backend.
  const syncTiles = useCallback(() => {
    const dpr = window.devicePixelRatio || 1;
    const tiles: TileRect[] = [];
    for (const inst of live) {
      if (inst.minimized) continue;
      const el = screens.current.get(inst.hwnd);
      if (!el) continue;
      const r = el.getBoundingClientRect();
      if (r.width < 8 || r.height < 8) continue;
      tiles.push({
        hwnd: inst.hwnd,
        x: Math.round(r.left * dpr), y: Math.round(r.top * dpr),
        w: Math.round(r.width * dpr), h: Math.round(r.height * dpr),
      });
    }
    const key = JSON.stringify(tiles);
    if (key === lastSync.current) return;
    lastSync.current = key;
    monitorSync(tiles).catch(err => setStatus(`Preview failed: ${String(err)}`));
  }, [live]);

  useLayoutEffect(() => { syncTiles(); });

  useEffect(() => {
    const el = gridRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      setBox({ w: el.clientWidth, h: el.clientHeight });
      lastSync.current = '';
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => () => { monitorSync([]).catch(() => {}); }, []);

  const focus = useCallback(async (inst: MonitorInstance) => {
    setSelected(inst.hwnd);
    try {
      const ok = await monitorFocus(inst.hwnd);
      if (!ok) setStatus('Windows refused to switch focus. Click again.');
      if (inst.minimized) window.setTimeout(refresh, 400);
    } catch (err) {
      setStatus(`Focus failed: ${String(err)}`);
    }
  }, [refresh]);

  const launch = useCallback(async (account: AccountView) => {
    const id = Number(placeId.trim());
    if (!Number.isInteger(id) || id <= 0) { setStatus('Enter a Place ID first'); return; }
    setLaunching(account.id);
    try {
      await joinGame(account.id, id);
      setStatus(`Launching @${account.username}…`);
    } catch (err) {
      setStatus(`Launch failed: ${String(err)}`);
    } finally {
      setLaunching(null);
    }
  }, [placeId]);

  const togglePin = useCallback(async () => {
    try { await monitorSetPin(!pinned); setPinned(!pinned); } catch (err) { setStatus(String(err)); }
  }, [pinned]);

  const toggleFullscreen = useCallback(async (value?: boolean) => {
    const next = value ?? !fullscreen;
    try { await monitorSetFullscreen(next); setFullscreen(next); } catch (err) { setStatus(String(err)); }
  }, [fullscreen]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'F11') { e.preventDefault(); toggleFullscreen(); }
      else if (e.key === 'Escape' && fullscreen) toggleFullscreen(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [fullscreen, toggleFullscreen]);

  const paused = instances.filter(i => i.minimized);
  const restorePaused = useCallback(async () => {
    for (const inst of paused) await monitorFocus(inst.hwnd).catch(() => {});
    window.setTimeout(refresh, 400);
  }, [paused, refresh]);

  const filters: [Filter, string][] = [
    ['running', `Running ${runningByAccount.size}`],
    ['offline', `Offline ${offlineCount}`],
    ['all', `All ${accounts.length}`],
  ];

  return (
    <div className="lm">
      <aside className="lm-side" aria-label="Accounts">
        <div className="lm-brand">
          <strong>Live Monitor</strong>
          <span>{instances.length} running · {offlineCount} offline</span>
        </div>

        <label className="lm-search">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true"><path d="M21 21l-5-5M18 10a8 8 0 1 1-16 0 8 8 0 0 1 16 0" /></svg>
          <input placeholder="Find an account" aria-label="Find an account" value={query} onChange={e => setQuery(e.target.value)} />
        </label>

        <div className="lm-chips" role="group" aria-label="Filter accounts">
          {filters.map(([v, label]) => (
            <button key={v} className={`lm-chip ${filter === v ? 'on' : ''}`} onClick={() => setFilter(v)}>{label}</button>
          ))}
        </div>

        {filter !== 'running' && (
          <label className="lm-place">
            <span>Launch into Place ID</span>
            <input inputMode="numeric" placeholder="e.g. 127888232241302" value={placeId} onChange={e => setPlaceId(e.target.value.replace(/\D/g, ''))} />
            {placeGame && <small className="lm-place-game" title={placeGame}>{placeGame}</small>}
          </label>
        )}

        <div className="lm-roster">
          {roster.map(a => {
            const inst = runningByAccount.get(a.id);
            const hue = hueOf(a.username);
            const isSel = inst && selected === inst.hwnd;
            return (
              <div key={a.id} className={`lm-row ${isSel ? 'sel' : ''}`}>
                <button className="lm-row-main" onClick={() => inst && focus(inst)} disabled={!inst} title={inst ? 'Bring this window to the front' : undefined}>
                  <span className={`lm-mono ${inst ? '' : 'off'}`} style={{ background: `hsl(${hue} 35% 24%)`, color: `hsl(${hue} 80% 82%)` }}>{monogram(a.username)}</span>
                  <span className="lm-row-text">
                    <strong>@{a.username}</strong>
                    <span>{[a.alias, inst ? (inst.minimized ? 'paused' : `${inst.mem_mb.toLocaleString()} MB`) : 'offline'].filter(Boolean).join(' · ')}</span>
                  </span>
                </button>
                {inst
                  ? <i className={`lm-dot ${inst.minimized ? 'paused' : ''}`} aria-label={inst.minimized ? 'Paused' : 'Running'} />
                  : <button className="lm-launch" onClick={() => launch(a)} disabled={launching === a.id}>{launching === a.id ? '…' : 'Launch'}</button>}
              </div>
            );
          })}
          {accounts.length > 0 && roster.length === 0 && <p className="lm-none">No accounts match.</p>}
        </div>

      </aside>

      <main className="lm-main">
        <div className="lm-toolbar">
          <strong>Running now</strong>
          <span className="lm-status">{status}</span>
          {paused.length > 0 && <button className="lm-ghost" onClick={restorePaused}>Restore paused ({paused.length})</button>}
          <button className={`lm-ghost ${pinned ? 'on' : ''}`} onClick={togglePin} aria-pressed={pinned} title="Keep this window on top">Pin</button>
          <button className="lm-primary" onClick={() => toggleFullscreen()} title="F11">{fullscreen ? 'Exit fullscreen' : 'Fullscreen'}</button>
        </div>

        <div className="lm-grid" ref={gridRef} style={{ gridTemplateColumns: `repeat(${grid.cols}, ${Math.max(grid.width, 0)}px)` }}>
          {live.map(inst => {
            const name = nameOf(inst);
            return (
              <article key={inst.hwnd} className={`lm-card ${selected === inst.hwnd ? 'sel' : ''}`}>
                <button
                  className={`lm-screen ${inst.minimized ? 'paused' : ''}`}
                  style={{ aspectRatio: String(aspect) }}
                  aria-label={`Bring ${name} to the front`}
                  ref={el => { if (el) screens.current.set(inst.hwnd, el); else screens.current.delete(inst.hwnd); }}
                  onClick={() => focus(inst)}
                >
                  {inst.minimized && <span className="lm-paused">Minimized<small>Click to restore and stream</small></span>}
                </button>
                <footer className="lm-card-foot">
                  <strong title={inst.account_id ? undefined : 'Not launched by RAM'}>{name}</strong>
                  <span className={`lm-state ${inst.minimized ? 'paused' : ''}`}>
                    {inst.minimized ? 'Paused' : `${inst.mem_mb.toLocaleString()} MB`}
                  </span>
                </footer>
              </article>
            );
          })}
          {loaded && live.length === 0 && (
            <div className="lm-empty">
              <strong>No Roblox clients running</strong>
              <span>Launch accounts from the list and they appear here.</span>
            </div>
          )}
        </div>
      </main>
    </div>
  );
}
