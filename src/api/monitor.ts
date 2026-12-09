import { invoke } from '@tauri-apps/api/core';

export interface MonitorInstance {
  pid: number;
  /** Source window handle; identifies the tile. */
  hwnd: number;
  account_id: string | null;
  username: string | null;
  alias: string | null;
  mem_mb: number;
  minimized: boolean;
  started_ms: number;
  /** Client-area size of the Roblox window (0 when minimized). */
  client_w: number;
  client_h: number;
}

export interface MonitorSnapshot {
  instances: MonitorInstance[];
}

/** Tile rect in the monitor window's client area, in physical pixels. */
export interface TileRect {
  hwnd: number;
  x: number;
  y: number;
  w: number;
  h: number;
}

export const openMonitorWindow = () => invoke<void>('open_monitor_window');
export const monitorList = () => invoke<MonitorSnapshot>('monitor_list');
export const monitorSync = (tiles: TileRect[]) => invoke<void>('monitor_sync', { tiles });
export const monitorFocus = (hwnd: number) => invoke<boolean>('monitor_focus', { hwnd });
export const monitorSetPin = (pinned: boolean) => invoke<void>('monitor_set_pin', { pinned });
export const monitorSetFullscreen = (fullscreen: boolean) => invoke<void>('monitor_set_fullscreen', { fullscreen });
