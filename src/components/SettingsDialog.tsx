import { useState, useEffect } from 'react';
import { getSettings, saveSettings, getThemes } from '../api/settings';
import type { AppSettings } from '../types/game';
import './SettingsDialog.css';
import { Modal } from './Modal';

/** Sizes offered for the Roblox window; any other size is "custom". Roblox opens
    no smaller than the first one, whatever it is told. */
const WINDOW_SIZES = ['816x638', '1024x768', '1280x720'];

interface SettingsDialogProps {
  isOpen: boolean;
  onClose: () => void;
}

export function SettingsDialog({ isOpen, onClose }: SettingsDialogProps) {
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [themes, setThemes] = useState<string[]>([]);
  const [customSize, setCustomSize] = useState(false);
  const [isLoading, setIsLoading] = useState(true);
  const [isSaving, setIsSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [success, setSuccess] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    Promise.all([getSettings(), getThemes()]).then(([settingsData, themesData]) => {
      if (!active) return;
      setSettings(settingsData);
      const { roblox_width: width, roblox_height: height } = settingsData;
      setCustomSize(width > 0 && !WINDOW_SIZES.includes(`${width}x${height}`));
      setThemes(themesData);
    }).catch(() => {
      if (active) setError('Failed to load settings. Make sure the backend is running.');
    }).finally(() => { if (active) setIsLoading(false); });
    return () => { active = false; };
  }, []);

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!settings) return;

    setIsSaving(true);
    setError(null);
    setSuccess(null);

    try {
      await saveSettings(settings);
      document.documentElement.dataset.theme = settings.theme;
      setSuccess('Settings saved successfully');
      setTimeout(() => {
        onClose();
      }, 1500);
    } catch (err: unknown) {
      console.error('Failed to save settings:', err);
      setError('Failed to save settings. Please try again.');
    } finally {
      setIsSaving(false);
    }
  };

  const handleChange = (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement>) => {
    if (!settings) return;

    const { name, value, type } = e.target as HTMLInputElement;
    
    setSettings({
      ...settings,
      [name]: type === 'checkbox' 
        ? (e.target as HTMLInputElement).checked 
        : type === 'number' 
          ? Number(value) 
          : value
    });
    
    // Clear status messages on edit
    setError(null);
    setSuccess(null);
  };

  const handleWindowSize = (e: React.ChangeEvent<HTMLSelectElement>) => {
    if (!settings) return;

    const { value } = e.target;
    setCustomSize(value === 'custom');
    // "Custom" starts from the size that was set, or else from the first one.
    const keep = value === 'custom' && settings.roblox_width > 0;
    if (!keep) {
      const size = value === 'off' ? '0x0' : value === 'custom' ? WINDOW_SIZES[0] : value;
      const [roblox_width, roblox_height] = size.split('x').map(Number);
      setSettings({ ...settings, roblox_width, roblox_height });
    }
    setError(null);
    setSuccess(null);
  };

  const windowSize = customSize ? 'custom'
    : settings && settings.roblox_width > 0 ? `${settings.roblox_width}x${settings.roblox_height}`
    : 'off';

  if (!isOpen) return null;

  return (
    <Modal title="Workspace settings" description="Make RAM work the way you do." onClose={onClose} className="settings-modal">

        <div className="dialog-body">
          {isLoading ? (
            <div className="loading-state">Loading settings...</div>
          ) : settings ? (
            <form id="settings-form" className="settings-form" onSubmit={handleSave}>
              <div className="form-group">
                <label htmlFor="api_port">API Port</label>
                <input
                  type="number"
                  id="api_port"
                  name="api_port"
                  className="input-field"
                  value={settings.api_port}
                  onChange={handleChange}
                  min={1024}
                  max={65535}
                  required
                />
              </div>

              <div className="form-group">
                <label htmlFor="nexus_port">Nexus Port</label>
                <input
                  type="number"
                  id="nexus_port"
                  name="nexus_port"
                  className="input-field"
                  value={settings.nexus_port}
                  onChange={handleChange}
                  min={1024}
                  max={65535}
                  required
                />
              </div>

              <div className="form-group">
                <label htmlFor="theme">Theme</label>
                <select
                  id="theme"
                  name="theme"
                  className="input-field"
                  value={settings.theme}
                  onChange={handleChange}
                >
                  {themes.map(t => (
                    <option key={t} value={t}>{t}</option>
                  ))}
                </select>
              </div>

              <div className="form-group">
                <label htmlFor="auto_refresh_minutes">Auto Refresh (Minutes, 0 to disable)</label>
                <input
                  type="number"
                  id="auto_refresh_minutes"
                  name="auto_refresh_minutes"
                  className="input-field"
                  value={settings.auto_refresh_minutes}
                  onChange={handleChange}
                  min={0}
                />
              </div>

              <div className="form-group">
                <label htmlFor="window_size">Roblox Window Size (all accounts)</label>
                <select id="window_size" className="input-field" value={windowSize} onChange={handleWindowSize}>
                  <option value="off">Leave Roblox alone</option>
                  {WINDOW_SIZES.map(s => (
                    <option key={s} value={s}>{s.replace('x', ' x ')}{s === WINDOW_SIZES[0] && ' (smallest)'}</option>
                  ))}
                  <option value="custom">Custom</option>
                </select>
              </div>

              {customSize && (
                <div className="form-row">
                  <div className="form-group">
                    <label htmlFor="roblox_width">Width</label>
                    <input
                      type="number"
                      id="roblox_width"
                      name="roblox_width"
                      className="input-field"
                      value={settings.roblox_width}
                      onChange={handleChange}
                      min={816}
                      max={9999}
                      required
                    />
                  </div>
                  <div className="form-group">
                    <label htmlFor="roblox_height">Height</label>
                    <input
                      type="number"
                      id="roblox_height"
                      name="roblox_height"
                      className="input-field"
                      value={settings.roblox_height}
                      onChange={handleChange}
                      min={638}
                      max={9999}
                      required
                    />
                  </div>
                </div>
              )}

              <div className="form-group checkbox-group">
                <input
                  type="checkbox"
                  id="close_to_tray"
                  name="close_to_tray"
                  checked={settings.close_to_tray}
                  onChange={handleChange}
                />
                <label htmlFor="close_to_tray">Keep running in the tray when the window is closed (needed for Neva Sleep)</label>
              </div>

              {error && <div className="error-message">{error}</div>}
              {success && <div className="success-message">{success}</div>}
            </form>
          ) : (
            <div className="error-message">Could not load settings.</div>
          )}
        </div>

        <div className="dialog-footer">
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={isSaving}>
            Cancel
          </button>
          <button 
            type="submit" 
            form="settings-form" 
            className="btn btn-primary" 
            disabled={isLoading || isSaving || !settings}
          >
            {isSaving ? 'Saving...' : 'Save Settings'}
          </button>
        </div>
    </Modal>
  );
}
