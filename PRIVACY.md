# Privacy Policy — FeatherFiles

**FeatherFiles** (a modified fork of [gelenmedya/rustyfiles](https://github.com/gelenmedya/rustyfiles)) has no telemetry, no analytics, no crash reporting, and no accounts. It does not collect, store, or transmit any personal data about you, your files, or how you use the application.

This program never initiates outbound network connections unless explicitly triggered by you or an enabled optional setting:

| Connection | When | What is sent | How to disable |
|---|---|---|---|
| **Updates** (`api.github.com`, `github.com`) | Every 2 hours only if *Settings › About › Download updates automatically* is enabled, or when clicking *Check for updates* | Standard GitHub Releases API request and installer package download from `AyoubBourhfella/FeatherFiles` | Turn off *Download updates automatically* in *Settings › About* |
| **Add-on & theme catalogue** (`raw.githubusercontent.com`) | Only when you manually open *Settings › Add-ons* or click Install on a theme/add-on (no background polling) | Standard HTTPS GET for `addons.json` / `themes.json` or the selected zip/theme | Do not open the Add-ons / Themes store |
| **Weather in the Dock** (`api.open-meteo.com`, `geocoding-api.open-meteo.com`) | Only if the Dock is enabled AND a city is entered or location lookup is enabled (both off by default) | Typed city name or coarse (~1 km) location | Leave city empty and *Use my location* off |
| **Calendar in the Dock** | Only if the Dock is enabled AND a calendar URL is configured (off by default) | Standard HTTP request to the URL you entered | Leave the calendar URL empty |
| **Web search** in Quick Search | Only when you explicitly pick *Search the web* | Your typed query opened in your browser's chosen search engine | Do not select web search results |
| **Ferry** (LAN transfer) | Only when explicitly turned on (off by default) | Local-network mDNS/TLS peer discovery and files sent directly between your devices | Leave Ferry off |
| **External links** (GitHub, upstream attribution) | Only when you click a link in *Settings › About* | Opens the URL in your default web browser | Do not click the link |

Network shares, FTP/SFTP servers, and mobile devices are accessed solely when you open them using credentials managed by Windows or entered by you.

## Third-Party Services

When any optional network feature above is triggered, that service's own privacy policy applies:
- [GitHub Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement)
- [Open-Meteo Privacy](https://open-meteo.com/en/terms#privacy)

## Uninstalling

FeatherFiles can be removed via Windows *Settings › Apps › Installed apps › FeatherFiles › Uninstall*. Settings remain in `%APPDATA%\rustyfiles` until you manually delete that folder. Any Windows integrations enabled at your request (Default file manager, `Win+E`, Open/Save dialogs, Dock) are automatically restored on uninstall or when toggled off in Settings.

Questions or issues: open an issue at https://github.com/AyoubBourhfella/FeatherFiles/issues.
