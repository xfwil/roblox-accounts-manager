import React, { useEffect, useRef } from 'react';
import './AccountContextMenu.css';

interface AccountContextMenuProps {
  x: number;
  y: number;
  isOpen: boolean;
  onClose: () => void;
  onRefresh: () => void;
  onCheckUnlock?: () => void;
  onCheckCaptcha?: () => void;
  onEditAlias: () => void;
  onSetGroup: () => void;
  onCopyUsername: () => void;
  onCopyCookie: () => void;
  onJoinGame: () => void;
  onOpenHome: () => void;
  /** Accounts that Edit Alias, Set Group, Copy Cookie and Open Roblox Home act on. */
  count: number;
  onAccountUtils: () => void;
  onOpenProfile: () => void;
  onRemove: () => void;
}

export function AccountContextMenu({
  x,
  y,
  isOpen,
  onClose,
  onRefresh,
  onCheckUnlock,
  onCheckCaptcha,
  onEditAlias,
  onSetGroup,
  onCopyUsername,
  onCopyCookie,
  count,
  onRemove,
  onJoinGame,
  onOpenHome,
  onAccountUtils,
  onOpenProfile
}: AccountContextMenuProps) {
  const menuRef = useRef<HTMLDivElement>(null);

  // Close when clicking outside
  useEffect(() => {
    const handleClickOutside = (event: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        onClose();
      }
    };

    const handleKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };

    if (isOpen) {
      document.addEventListener('mousedown', handleClickOutside);
      document.addEventListener('keydown', handleKey);
    }
    return () => {
      document.removeEventListener('mousedown', handleClickOutside);
      document.removeEventListener('keydown', handleKey);
    };
  }, [isOpen, onClose]);

  if (!isOpen) return null;

  // Keep menu in viewport bounds
  // Adjust height estimate for new items (10 items + separators ≈ 390px)
  const style: React.CSSProperties = {
    top: Math.max(8, Math.min(y, window.innerHeight - 410)),
    left: Math.max(8, Math.min(x, window.innerWidth - 220)),
  };

  return (
    <div className="context-menu" style={style} ref={menuRef} onClick={event => event.stopPropagation()}>
      <button className="context-menu-item" onClick={() => { onRefresh(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <polyline points="23 4 23 10 17 10"></polyline>
          <polyline points="1 20 1 14 7 14"></polyline>
          <path d="M3.51 9a9 9 0 0 1 14.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0 0 20.49 15"></path>
        </svg>
        Refresh
      </button>
      {onCheckUnlock && (
        <button className="context-menu-item" title="Press Unlock via Roblox and see which check it asks for (Captcha Login / Facelock)" onClick={() => { onCheckUnlock(); onClose(); }}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <rect x="3" y="11" width="18" height="11" rx="2"></rect>
            <path d="M7 11V7a5 5 0 0 1 9.9-1"></path>
          </svg>
          Check unlock
        </button>
      )}
      {onCheckCaptcha && (
        <button className="context-menu-item" title="Probe game-join with this cookie and report if the account hits a captcha (V1 / V2) or is clear" onClick={() => { onCheckCaptcha(); onClose(); }}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <path d="M9 12l2 2 4-4"></path>
            <path d="M12 3c2.5 2 5 2 7 2a12 12 0 0 1-7 14 12 12 0 0 1-7-14c2 0 4.5 0 7-2z"></path>
          </svg>
          Check captcha
        </button>
      )}
      <button className="context-menu-item" onClick={() => { onEditAlias(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M12 20h9"></path>
          <path d="M16.5 3.5a2.121 2.121 0 0 1 3 3L7 19l-4 1 1-4L16.5 3.5z"></path>
        </svg>
        {count > 1 ? `Edit Alias (${count})` : 'Edit Alias'}
      </button>
      <button className="context-menu-item" onClick={() => { onSetGroup(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <polygon points="22 3 2 3 10 12.46 10 19 14 21 14 12.46 22 3"></polygon>
        </svg>
        {count > 1 ? `Set Group (${count})` : 'Set Group'}
      </button>
      <button className="context-menu-item" onClick={() => { onCopyUsername(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2"></path>
          <circle cx="12" cy="7" r="4"></circle>
        </svg>
        Copy Username
      </button>
      <button className="context-menu-item" onClick={() => { onCopyCookie(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect>
          <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path>
        </svg>
        {count > 1 ? `Copy Cookies (${count})` : 'Copy Cookie'}
      </button>
      
      <button className="context-menu-item" onClick={() => { onJoinGame(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <polygon points="5 3 19 12 5 21 5 3"></polygon>
        </svg>
        Join Game
      </button>
      <button className="context-menu-item" title="Open the Roblox app logged in, without joining a game" onClick={() => { onOpenHome(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <path d="M3 10.5 12 3l9 7.5V20a1 1 0 0 1-1 1h-5v-7H9v7H4a1 1 0 0 1-1-1z"></path>
        </svg>
        {count > 1 ? `Open Roblox Home (${count})` : 'Open Roblox Home'}
      </button>
      <button className="context-menu-item" onClick={() => { onAccountUtils(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <circle cx="12" cy="12" r="3"></circle>
          <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z"></path>
        </svg>
        Account Utilities
      </button>
      <button className="context-menu-item" onClick={() => { onOpenProfile(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <circle cx="12" cy="12" r="10"></circle>
          <line x1="2" y1="12" x2="22" y2="12"></line>
          <path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z"></path>
        </svg>
        Open Browser
      </button>
      <div className="context-menu-separator"></div>
      
      <button className="context-menu-item context-menu-danger" onClick={() => { onRemove(); onClose(); }}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <polyline points="3 6 5 6 21 6"></polyline>
          <path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"></path>
        </svg>
        Remove Account
      </button>
    </div>
  );
}
