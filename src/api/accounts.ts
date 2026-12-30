import { invoke } from '@tauri-apps/api/core';
import type { AccountView } from '../types';

export async function listAccounts(): Promise<AccountView[]> {
  return invoke<AccountView[]>('list_accounts');
}

export async function getAccount(id: string): Promise<AccountView> {
  return invoke<AccountView>('get_account', { id });
}

export async function addAccount(
  cookie: string,
  group?: string,
  alias?: string,
): Promise<AccountView> {
  return invoke<AccountView>('add_account', { cookie, group, alias });
}

export async function removeAccount(id: string): Promise<void> {
  return invoke<void>('remove_account', { id });
}

export async function updateAccount(
  id: string,
  updates: {
    alias?: string;
    group?: string;
    description?: string;
    fields?: Record<string, string>;
  },
): Promise<AccountView> {
  return invoke<AccountView>('update_account', { id, ...updates });
}

export async function refreshAccount(id: string): Promise<AccountView> {
  return invoke<AccountView>('refresh_account', { id });
}

export async function reorderAccounts(ids: string[]): Promise<void> {
  return invoke<void>('reorder_accounts', { ids });
}

export async function getGroups(): Promise<string[]> {
  return invoke<string[]>('get_groups');
}

/** Give accounts the same alias. An empty one removes it. */
export async function setAlias(ids: string[], alias: string): Promise<AccountView[]> {
  return invoke<AccountView[]>('set_alias', { ids, alias });
}

/** Add accounts to groups and take them out of others. Their other groups stay. */
export async function editAccountGroups(ids: string[], add: string[], remove: string[]): Promise<AccountView[]> {
  return invoke<AccountView[]>('edit_account_groups', { ids, add, remove });
}

export async function createGroup(name: string): Promise<string[]> {
  return invoke<string[]>('create_group', { name });
}

export async function renameGroup(from: string, to: string): Promise<string[]> {
  return invoke<string[]>('rename_group', { from, to });
}

export async function deleteGroup(name: string): Promise<string[]> {
  return invoke<string[]>('delete_group', { name });
}

export async function getAccountCount(): Promise<number> {
  return invoke<number>('get_account_count');
}

/** Press Unlock on a moderated account via the API; returns what Roblox asked for. */
export async function checkUnlock(id: string): Promise<string> {
  return invoke<string>('check_unlock', { id });
}

/** Probe game-join to see if the account hits a captcha (CAPTCHA_V1 / CAPTCHA_V2 / UNKNOWN) or is clear. */
export async function checkCaptcha(id: string, placeId?: string): Promise<string> {
  return invoke<string>('check_captcha', { id, placeId });
}
