import { useEffect, useState } from 'react';
import { getGameDetails } from '../api/game';

/**
 * Place ID → game name lookup, shared by every component.
 * Names are cached in localStorage so the dropdowns show them instantly on the next start;
 * a failed lookup is not cached, so it is retried later.
 */
const STORAGE_KEY = 'ram.gameNames';
const names = new Map<number, string>();
const inflight = new Map<number, Promise<string | null>>();
const listeners = new Set<() => void>();

try {
  const raw = localStorage.getItem(STORAGE_KEY);
  if (raw) for (const [k, v] of Object.entries(JSON.parse(raw) as Record<string, string>)) names.set(Number(k), v);
} catch { /* corrupt cache: start empty */ }

function persist() {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(Object.fromEntries(names)));
  } catch { /* storage full or unavailable */ }
}

export function cachedGameName(placeId: number | null | undefined): string | null {
  return placeId ? names.get(placeId) ?? null : null;
}

export function fetchGameName(placeId: number): Promise<string | null> {
  const hit = names.get(placeId);
  if (hit) return Promise.resolve(hit);
  let p = inflight.get(placeId);
  if (!p) {
    p = getGameDetails(placeId)
      .then(list => {
        const name = list[0]?.name?.trim() || null;
        if (name) {
          names.set(placeId, name);
          persist();
          listeners.forEach(l => l());
        }
        return name;
      })
      .catch(() => null)
      .finally(() => inflight.delete(placeId));
    inflight.set(placeId, p);
  }
  return p;
}

/** Re-render when any name arrives, and look up the given place IDs that are not known yet. */
export function useGameNames(placeIds: (number | null | undefined)[], delayMs = 0) {
  const [, bump] = useState(0);
  useEffect(() => {
    const l = () => bump(n => n + 1);
    listeners.add(l);
    return () => { listeners.delete(l); };
  }, []);

  const key = placeIds.filter(Boolean).join(',');
  useEffect(() => {
    const ids = key ? key.split(',').map(Number).filter(id => !names.has(id)) : [];
    if (ids.length === 0) return;
    const t = window.setTimeout(() => ids.forEach(id => { fetchGameName(id); }), delayMs);
    return () => window.clearTimeout(t);
  }, [key, delayMs]);

  return cachedGameName;
}
