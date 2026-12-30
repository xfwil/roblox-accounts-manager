import { useState, useEffect, useCallback } from 'react';
import { listen } from '@tauri-apps/api/event';
import { useAccounts } from './hooks/useAccounts';
import { WorkspaceNav } from './components/WorkspaceNav';
import { Icon } from './components/Icon';
import { AccountList } from './components/AccountList';
import { JoinGameBar } from './components/JoinGameBar';
import { AddAccountDialog } from './components/AddAccountDialog';
import { JoinGameDialog } from './components/JoinGameDialog';
import { ServerBrowserPage } from './components/ServerBrowserPage';
import { ReportsPage } from './components/ReportsPage';
import { GroupsPage } from './components/GroupsPage';
import { AccountUtilsDialog } from './components/AccountUtilsDialog';
import { ImportExportDialog } from './components/ImportExportDialog';
import { SettingsDialog } from './components/SettingsDialog';
import { MultiLoginPage } from './components/MultiLoginPage';
import * as api from './api/accounts';
import { getAccountCookie } from './api/importExport';
import { openLoginWindow } from './api/login';
import { usePresence } from './hooks/usePresence';
import type { AccountView } from './types/account';
import { getSettings } from './api/settings';
import { openHome } from './api/game';
import { openMonitorWindow } from './api/monitor';
import './workspace.css';
import './shell.css';

function App() {
  const {
    accounts,
    loading: accountsLoading,
    error: accountsError,
    fetchAccounts,
    addAccount,
    removeAccount,
    refreshAccount,
    refreshAll,
    updateAccount,
    setAlias,
    editAccountGroups
  } = useAccounts();

  const [isAddDialogOpen, setIsAddDialogOpen] = useState(false);
  const [isJoinGameOpen, setIsJoinGameOpen] = useState(false);
  const [isAccountUtilsOpen, setIsAccountUtilsOpen] = useState(false);
  const [isImportExportOpen, setIsImportExportOpen] = useState(false);
  const [view, setView] = useState<'accounts' | 'multilogin' | 'servers' | 'reports' | 'groups'>('reports');
  const [isSettingsOpen, setIsSettingsOpen] = useState(false);
  const [selectedAccountId, setSelectedAccountId] = useState<string | null>(null);
  const [selectedAccountIds, setSelectedAccountIds] = useState<string[]>([]);

  const [searchQuery, setSearchQuery] = useState('');
  const [selectedGroup, setSelectedGroup] = useState('All');
  const [groups, setGroups] = useState<string[]>([]);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    getSettings().then(settings => {
      document.documentElement.dataset.theme = settings.theme;
    }).catch(() => { /* Default theme remains available without the desktop backend. */ });
  }, []);

  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(null), 6000);
    return () => window.clearTimeout(timer);
  }, [notice]);

  // Account errors go to the dismissable toast instead of a banner that sticks around.
  useEffect(() => {
    if (accountsError) setNotice(accountsError);
  }, [accountsError]);

  const userIds = accounts.filter(a => a.user_id !== null).map(a => a.user_id as number);
  const { presenceMap } = usePresence(userIds);

  // Handle login via WebView
  const handleLogin = useCallback(async () => {
    try {
      await openLoginWindow();
    } catch (err) {
      console.error('Failed to open login window', err);
      setNotice(`Unable to open login: ${String(err)}`);
    }
  }, []);

  // Listen for login-complete event from Rust backend
  useEffect(() => {
    const unlisten = listen<{ success: boolean; account: AccountView | null; error: string | null }>(
      'login-complete',
      (event) => {
        if (event.payload.success) {
          // Refresh accounts list to include the newly added account
          fetchAccounts();
        } else {
          console.error('Login failed:', event.payload.error);
          setNotice(event.payload.error || 'Login failed. Please try again.');
        }
      }
    );
    return () => {
      unlisten.then((fn) => fn());
    };
  }, [fetchAccounts]);

  // Open-browser re-login: backend saved (or refused) the window's new cookie
  useEffect(() => {
    const unlisten = listen<{ username: string; saved: boolean; message: string }>('browser-cookie', (event) => {
      setNotice(event.payload.message);
      if (event.payload.saved) fetchAccounts();
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, [fetchAccounts]);

  // Surface login page state (captcha / locked / 2sv / wrong password) detected
  // inside the Roblox login window, so the user knows why it's stuck.
  useEffect(() => {
    const messages: Record<string, string> = {
      captcha: 'Captcha detected in the login window — solve it there to continue.',
      locked: 'Account locked: Roblox wants a human check. Confirm it in the login window.',
      twostep: '2-step verification required — enter your code in the login window.',
      error: 'Login failed: incorrect username or password.',
      blocked: 'Roblox said "unknown error": this IP is being refused. Wait a bit or change IP (toggle mobile data), then try again.',
    };
    const unlisten = listen<{ label: string; state: string }>('login-state', (event) => {
      const msg = messages[event.payload.state];
      if (msg) setNotice(msg);
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  // Fetch groups on mount and when accounts change
  useEffect(() => {
    const fetchGroups = async () => {
      try {
        const data = await api.getGroups();
        setGroups(data);
      } catch (err) {
        console.error('Failed to fetch groups', err);
      }
    };
    fetchGroups();
  }, [accounts]);

  // Group management (Groups page)
  const handleCreateGroup = useCallback(async (name: string) => {
    try { setGroups(await api.createGroup(name)); } catch (err) { setNotice(`Create group failed: ${String(err)}`); }
  }, []);
  const handleRenameGroup = useCallback(async (from: string, to: string) => {
    try { setGroups(await api.renameGroup(from, to)); await fetchAccounts(); setSelectedGroup(g => g === from ? to : g); }
    catch (err) { setNotice(`Rename group failed: ${String(err)}`); }
  }, [fetchAccounts]);
  const handleDeleteGroup = useCallback(async (name: string) => {
    try { setGroups(await api.deleteGroup(name)); await fetchAccounts(); setSelectedGroup(g => g === name ? 'All' : g); }
    catch (err) { setNotice(`Delete group failed: ${String(err)}`); }
  }, [fetchAccounts]);

  // Actions triggered from context menu
  const handleJoinGame = (accountId: string) => {
    setSelectedAccountId(accountId);
    setIsJoinGameOpen(true);
  };

  // One after another: the backend spaces launches out so Roblox doesn't refuse them.
  const handleOpenHome = async (accountIds: string[]) => {
    const failed: string[] = [];
    for (const [i, id] of accountIds.entries()) {
      setNotice(accountIds.length > 1 ? `Opening Roblox ${i + 1}/${accountIds.length}...` : 'Opening Roblox...');
      try {
        await openHome(id);
      } catch (err) {
        console.error('Failed to open Roblox home', err);
        failed.push(`${accounts.find(a => a.id === id)?.username ?? 'Account'}: ${String(err)}`);
      }
    }
    if (failed.length === 1) setNotice(`Unable to open Roblox for ${failed[0]}`);
    else if (failed.length > 1) setNotice(`${failed.length} of ${accountIds.length} accounts could not open Roblox. ${failed[0]}`);
  };

  const handleAccountUtils = (accountId: string) => {
    setSelectedAccountId(accountId);
    setIsAccountUtilsOpen(true);
  };

  const handleCopyCookie = async (accountIds: string[]) => {
    try {
      // One cookie per line, in list order
      const cookies = await Promise.all(accountIds.map(getAccountCookie));
      await navigator.clipboard.writeText(cookies.join('\n'));
      setNotice(`${cookies.length > 1 ? `${cookies.length} cookies` : 'Cookie'} copied. Keep it private and never share it.`);
    } catch (err) {
      console.error('Failed to copy cookie', err);
      setNotice('Unable to copy cookie. Please try again.');
    }
  };

  const selectedAccount = selectedAccountId 
    ? accounts.find(a => a.id === selectedAccountId) || null 
    : null;
  const inspectedAccount = accounts.find(account => account.id === selectedAccountIds[0]);

  return (
    <div className="app-container">
      <WorkspaceNav groups={groups} selectedGroup={selectedGroup} onGroup={(g) => { setSelectedGroup(g); setView('accounts'); }} onGroups={() => setView('groups')} count={accounts.length} onServers={() => setView('servers')} onReports={() => setView('reports')} onTransfer={() => setIsImportExportOpen(true)} onSettings={() => setIsSettingsOpen(true)} onMultiLogin={() => setView('multilogin')} onMonitor={() => openMonitorWindow().catch(err => setNotice(String(err)))} activeView={view} />
      <div className="workspace-shell">
      <header className="workspace-header">
        <div className="workspace-breadcrumb">Workspace <span>/</span> <strong>{view === 'multilogin' ? 'Multi-login' : view === 'servers' ? 'Server browser' : view === 'reports' ? 'Reports' : view === 'groups' ? 'Groups' : selectedGroup === 'All' ? 'All accounts' : selectedGroup}</strong></div>
        <span className="workspace-summary"><i className="summary-dot" />{Array.from(presenceMap.values()).filter(p => p.presenceType > 0).length} online</span>
      </header>
      {/* Kept mounted (hidden when inactive) so an in-progress bulk run, its
          live cards and the export textarea survive switching tabs. */}
      <main className="workspace-main" style={{ display: view === 'multilogin' ? undefined : 'none' }}><MultiLoginPage onProgress={fetchAccounts} /></main>
      <main className="workspace-main" style={{ display: view === 'servers' ? undefined : 'none' }}><ServerBrowserPage selectedAccountIds={selectedAccountIds} /></main>
      {view === 'reports' && <main className="workspace-main"><ReportsPage accounts={accounts} onRefresh={refreshAll} onCopyCookies={handleCopyCookie} refreshing={accountsLoading} /></main>}
      {view === 'groups' && <main className="workspace-main"><GroupsPage accounts={accounts} groups={groups} onCreate={handleCreateGroup} onRename={handleRenameGroup} onDelete={handleDeleteGroup} onOpenGroup={(g) => { setSelectedGroup(g); setView('accounts'); }} /></main>}
      {/* Hidden, not unmounted, so the account selection survives visiting the server browser */}
      <main className="workspace-main" style={{ display: view === 'accounts' ? undefined : 'none' }}>
      <section className="workspace-heading" aria-label="Account overview">
        <div><h1>{selectedGroup === 'All' ? 'Your accounts' : selectedGroup}</h1><p>A little organization. A lot more play.</p></div>
        <div className="heading-actions"><button className="btn btn-secondary" onClick={handleLogin}>Login with Roblox <Icon name="arrow" size={15} /></button><button className="btn btn-primary" onClick={() => setIsAddDialogOpen(true)}><Icon name="plus" size={16} />Add account</button></div>
      </section>
      <div className="workspace-columns">
      <section className="account-workspace" aria-label="Managed accounts">
      <div className="library-controls"><label className="library-search"><Icon name="search" size={17} /><input placeholder="Find an account..." aria-label="Search accounts" value={searchQuery} onChange={event => setSearchQuery(event.target.value)} /></label><button className="btn btn-ghost" onClick={() => refreshAll()} disabled={accountsLoading}><span className={accountsLoading ? 'spin' : ''}><Icon name="refresh" size={16} /></span>Refresh</button></div>
      <select className="input-field compact-group-filter" aria-label="Filter accounts by group" value={selectedGroup} onChange={event => setSelectedGroup(event.target.value)}><option value="All">All groups</option>{groups.map(group => <option key={group} value={group}>{group}</option>)}</select>

      <AccountList
        accounts={accounts}
        loading={accountsLoading}
        error={accountsError}
        searchQuery={searchQuery}
        selectedGroup={selectedGroup}
        groups={groups}
        presenceMap={presenceMap}
        onRefresh={refreshAccount}
        onUpdate={updateAccount}
        onSetAlias={setAlias}
        onEditGroups={editAccountGroups}
        onRemove={removeAccount}
        onJoinGame={handleJoinGame}
        onOpenHome={handleOpenHome}
        onAccountUtils={handleAccountUtils}
        onCopyCookie={handleCopyCookie}
        onSelectionChange={setSelectedAccountIds}
        onNotice={setNotice}
      />
      <footer className="library-footer"><span>{accounts.length} total accounts</span><span>Ctrl / ⌘ + click to select multiple · Right-click for actions</span></footer>
      </section>
      <aside className="session-panel" aria-label="Session controls">
        <header className="session-heading"><span className="session-icon"><Icon name="play" size={20} /></span><h2>Launch a session</h2><p>Your next adventure starts here.</p></header>
        <div className="session-selection"><span>Launching with</span><strong>{selectedAccountIds.length ? `${selectedAccountIds.length} selected account${selectedAccountIds.length > 1 ? 's' : ''}` : 'No accounts selected'}</strong><p>{inspectedAccount ? inspectedAccount.username + (selectedAccountIds.length > 1 ? ` + ${selectedAccountIds.length - 1} more` : '') : 'Choose accounts from your library.'}</p></div>
        <JoinGameBar selectedAccountIds={selectedAccountIds} />
        <button className="server-shortcut" onClick={() => setView('servers')}><Icon name="server" /><span>Find a public server<small>Browse available game instances</small></span><Icon name="arrow" size={16} /></button>
        {inspectedAccount ? <section className="inspector"><h3>Account details</h3><div className="inspector-identity"><span className="account-monogram">{inspectedAccount.username.slice(0,2).toUpperCase()}</span><div><strong>{inspectedAccount.username}</strong><p>{inspectedAccount.display_name || 'Roblox account'}</p></div></div><dl><div><dt>Group</dt><dd>{inspectedAccount.group || 'Ungrouped'}</dd></div><div><dt>Balance</dt><dd>{inspectedAccount.robux === null ? 'Unavailable' : `R$ ${inspectedAccount.robux.toLocaleString()}`}</dd></div></dl><button className="btn btn-secondary" onClick={() => handleAccountUtils(inspectedAccount.id)}>Manage account<Icon name="arrow" size={14} /></button></section> : <div className="session-tip"><Icon name="accounts" /><p>Select multiple accounts to launch them together. Use Shift + click to select a range.</p></div>}
      </aside>
      </div>
      </main>

      </div>

      {isAddDialogOpen && <AddAccountDialog
        isOpen={isAddDialogOpen}
        onClose={() => setIsAddDialogOpen(false)}
        onAdd={addAccount}
        groups={groups}
      />}

      {isJoinGameOpen && <JoinGameDialog
        key={selectedAccountId}
        isOpen={isJoinGameOpen}
        onClose={() => setIsJoinGameOpen(false)}
        accountId={selectedAccountId}
      />}

      {isAccountUtilsOpen && <AccountUtilsDialog
        key={selectedAccountId}
        isOpen={isAccountUtilsOpen}
        onClose={() => setIsAccountUtilsOpen(false)}
        account={selectedAccount}
      />}

      <ImportExportDialog
        isOpen={isImportExportOpen}
        onClose={() => setIsImportExportOpen(false)}
        onImportComplete={() => {
          // After import, re-fetch full account list from store to pick up new accounts
          fetchAccounts();
        }}
      />

      {isSettingsOpen && <SettingsDialog
        isOpen={isSettingsOpen}
        onClose={() => setIsSettingsOpen(false)}
      />}

      {notice && <div className="workspace-toast" role="status"><span>{notice}</span><button className="btn btn-icon" aria-label="Dismiss notification" onClick={() => setNotice(null)}>×</button></div>}

    </div>
  );
}

export default App;
