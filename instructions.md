## 👋 Welcome to Ripple

The bar at the top of your screen is the **Island**. It has three modes.

### Still Mode

The small idle state. With standby mode on (the default), the Island rests in Quick Mode instead. With "Hide when inactive" on, it disappears until something happens.

### Quick Mode

Hover over the Island. It shows the time, weather and battery, or the current track with playback controls while music plays.

### Large Mode

Click the Island. It shows the tabs: Browser Search, Workflows & QA, Overview, AI Assistant, Clipboard, Tasks, Calendar, Notes, System, AI Limits, Shelf, T3 Code, Plugins and more.

- Left and Right arrows, or the mouse wheel, switch tabs.
- Ctrl + 1 to 8 jumps to one of the first eight tabs.

### Settings

Settings open in their own window: click the gear on the Overview tab, or pick Settings in the tray menu. Changes apply right away. There you can reorder and hide tabs, pick a theme and position, set your weather location, and connect Nextcloud, Google Tasks, Google Drive, an AI provider or T3 Code.

### Connecting Google Tasks and Google Drive

1. In Google Cloud, enable the Google Tasks API and Google Drive API for the services you want. Configure the OAuth consent screen, add your account as a test user if needed, and create an OAuth client of type **Desktop app**.
2. Open **Settings → Tasks** or **Settings → Shelf**. Under **Accounts → Advanced · Google OAuth**, enter the desktop client ID and client secret. Both tabs use these settings for new sign-ins. This build has a placeholder Ripple client ID, so you need your own.
3. Click **Connect Google Tasks** or **Connect Google Drive**, choose an account in your browser and grant access. Run Ripple and the browser on the same computer for the temporary loopback redirect. Repeat in the other tab if you want both services. You can choose different accounts.
4. Open the corresponding Island tab to sync. Switching accounts uploads the tab’s existing local items to the newly selected account. Choose a saved account in that tab’s **Accounts** section to switch back. Notes and Calendar use Nextcloud only.

See the [guide](docs/GUIDE.md) for every feature.
