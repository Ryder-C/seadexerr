# Seadexerr

A Prowlarr indexer for [Seadex](https://releases.moe/) torrents. Always get the best Seadex release.

> [!NOTE]
> Seadexerr tags every release with the indexer flags `Freeleech25`, `DoubleUpload`,
> `Internal` and `Scene`. Releases from other indexers almost never have all four.

## Docker Compose

```yaml
services:
  seadexerr:
    image: ghcr.io/ryder-c/seadexerr:latest
    container_name: seadexerr
    environment:
      - SONARR_BASE_URL=http://localhost:8989/
      - SONARR_API_KEY=<your api key here>
      - RADARR_BASE_URL=http://localhost:7878/
      - RADARR_API_KEY=<your api key here>
    volumes:
      - ./data:/data
```

<details>
<summary>Advanced Configuration</summary>
Most can be left as default

| Variable                    | Default                                                              | Purpose                                                                                                     |
| --------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| `SONARR_API_KEY`            | (optional\*)                                                         | Sonarr API key used to resolve series titles. Required if using Sonarr.                                     |
| `SONARR_BASE_URL`           | `http://localhost:8989/`                                             | Base URL for your Sonarr instance.                                                                          |
| `RADARR_API_KEY`            | (optional\*)                                                         | Radarr API key used to resolve movie titles. Required if using Radarr.                                      |
| `RADARR_BASE_URL`           | `http://localhost:7878/`                                             | Base URL for your Radarr instance.                                                                          |
| `SEADEXERR_HOST`            | `0.0.0.0`                                                            | Interface the HTTP server listens on.                                                                       |
| `SEADEXERR_PORT`            | `2071`                                                               | TCP port Seadexerr binds to. Must be a valid `u16`.                                                         |
| `SEADEXERR_PUBLIC_BASE_URL` | (optional; falls back to `http://{SEADEXERR_HOST}:{SEADEXERR_PORT}`) | Base URL advertised in the Torznab feed. Set when running behind a reverse proxy.                           |
| `AB_PASSKEY`                | (optional)                                                           | AnimeBytes passkey. See [AnimeBytes Support](#animebytes-support).                                          |

\* At least one of `SONARR_API_KEY` or `RADARR_API_KEY` must be provided. If only one is provided, the other service is disabled.

### Docker Secrets

`SONARR_API_KEY`, `RADARR_API_KEY` and `AB_PASSKEY` can also be read from a file by appending `_FILE` to the variable name. Set either the variable or its `_FILE` variant, not both.

```yaml
services:
  seadexerr:
    image: ghcr.io/ryder-c/seadexerr:latest
    environment:
      - SONARR_API_KEY_FILE=/run/secrets/sonarr_api_key
    secrets:
      - sonarr_api_key

secrets:
  sonarr_api_key:
    file: ./sonarr_api_key.txt
```

</details>

## Prowlarr & Sonarr Integration

In Prowlarr:

1. Click on **Add Indexer**
2. Search for **Generic Torznab** and click it
3. Change **Name** to `Seadexerr`
4. Set **Url** to `http://seadexerr:2071`
5. Click **Test** and **Save**

In Sonarr or Radarr:

1. Go to **Settings → Custom Formats**
2. Create a new **Custom Format** named `Seadex`
3. Add four **Indexer Flag** conditions, one for each of `Freeleech25`, `DoubleUpload`,
   `Internal` and `Scene`
4. Check **Required** on all four (leave **Negate** unchecked)
5. Click **Test** and **Save**
6. Go to **Settings → Profiles**
7. Click on your profile and give a high score to Seadex (Ex: 5000)

<details>
<summary>Setting up the custom format with recyclarr</summary>

If [recyclarr](https://recyclarr.dev) manages your Sonarr/Radarr, you can define the custom format there instead of clicking it together in the UI, so it lives in your config with the rest of your setup.

Save the format for each app next to your recyclarr config. The two apps number their indexer flags differently, so each gets its own file.

**Sonarr** (`custom-formats/sonarr/seadex.json`)

```json
{
  "trash_id": "seadex",
  "name": "Seadex",
  "includeCustomFormatWhenRenaming": false,
  "specifications": [
    {
      "name": "Freeleech25",
      "implementation": "IndexerFlagSpecification",
      "negate": false,
      "required": true,
      "fields": { "value": 64 }
    },
    {
      "name": "DoubleUpload",
      "implementation": "IndexerFlagSpecification",
      "negate": false,
      "required": true,
      "fields": { "value": 4 }
    },
    {
      "name": "Internal",
      "implementation": "IndexerFlagSpecification",
      "negate": false,
      "required": true,
      "fields": { "value": 8 }
    },
    {
      "name": "Scene",
      "implementation": "IndexerFlagSpecification",
      "negate": false,
      "required": true,
      "fields": { "value": 16 }
    }
  ]
}
```

**Radarr** (`custom-formats/radarr/seadex.json`)

```json
{
  "trash_id": "seadex",
  "name": "Seadex",
  "includeCustomFormatWhenRenaming": false,
  "specifications": [
    {
      "name": "Freeleech25",
      "implementation": "IndexerFlagSpecification",
      "negate": false,
      "required": true,
      "fields": { "value": 512 }
    },
    {
      "name": "DoubleUpload",
      "implementation": "IndexerFlagSpecification",
      "negate": false,
      "required": true,
      "fields": { "value": 4 }
    },
    {
      "name": "Internal",
      "implementation": "IndexerFlagSpecification",
      "negate": false,
      "required": true,
      "fields": { "value": 32 }
    },
    {
      "name": "Scene",
      "implementation": "IndexerFlagSpecification",
      "negate": false,
      "required": true,
      "fields": { "value": 128 }
    }
  ]
}
```

Point recyclarr at that folder in `settings.yml` (needs recyclarr 7.5.2 or newer):

```yaml
resource_providers:
  - name: local-cfs-sonarr
    type: custom-formats
    path: /config/custom-formats/sonarr
    service: sonarr
  - name: local-cfs-radarr
    type: custom-formats
    path: /config/custom-formats/radarr
    service: radarr
```

Then score it in your config like any other custom format:

```yaml
custom_formats:
  - trash_ids:
      - seadex
    assign_scores_to:
      - name: <your profile>
        score: 5000
```

</details>

## Release Scoring

When several releases exist for the same entry, Seadexerr picks the one you'd
prefer. By default it favors the Best release. To change what wins, make a
`scoring.toml` in your data directory.

See [`example_scoring.toml`](example_scoring.toml) for a fully commented file.
Every option has a default, so keep only what you care about.

## AnimeBytes Support

Seadexerr can also serve AnimeBytes releases listed on Seadex. Set
`AB_PASSKEY` to your AnimeBytes passkey to enable it.

> [!NOTE]
> I rely on issue reports to find and fix AnimeBytes-specific breakage.

This project uses [AniBridge Mappings](https://github.com/anibridge/anibridge-mappings).

Contributions and feature suggestions are welcome. Open an issue or submit a pull request to get involved.
