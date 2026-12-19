# Spec: radio licence registers ("Licensed to: …")

- **Spec author:** a spec author (research). Public government data and its documentation only; no other program's code.
- **Sources:** every page listed per country below; rows in `KNOWLEDGE.md` § Provenance.

## Implementation status

- **Implemented in:**
  - `adapters/licences/src/lib.rs`: the source list, download with conditional GET, the index and the lookup.
  - `adapters/licences/src/import.rs`: the ULS, TAFL and Traficom parsers.
  - CLI `crates/sdr-server/src/licences.rs`: `rustsdr licences download <country>` and `rustsdr licences <freq> --near lat,lon`.
  - App `crates/sdr-app/src/ui/licences.rs`: Settings › Licences has Download / Update / Stop, and the spectrum cursor shows "Licensed to".
  - Assistant tool `licence_lookup` in `crates/sdr-mcp/src/tools.rs`: reads the local indexes only and never downloads.
- **Done:** all three included registers (USA, Canada, Finland). Everything in "Datasets used" and "Local index" works as written: the plain User-Agent `RustSDR`, ETag / Last-Modified kept in `<file>.etag`, raw downloads deleted after import, and a binary-search lookup in the sorted TSV files. Nothing is bundled. A register is fetched only on Download / Update or the CLI command. The native build only (not the browser build).
- **Not implemented:** the dropped countries (by decision), and EM bandwidth for the US (as written).
- **Tests:**
  - `import.rs`: `uls_keeps_active_licences_without_addresses`, `tafl_drops_addresses_contacts_and_cancelled`, `csv_record_spanning_lines`, `traficom_stations`.
  - `lib.rs`: `lookup_ranks_by_frequency_then_distance`, `stems_and_distance`, and `download_finland` (ignored; needs the network).
- **Deviations from this spec:** none known. Added since the spec was written: connecting gives up after 30 s; a download can be stopped; results are sorted by frequency distance, then by distance from the user's location.
- **`shortcut:` limits in the code:**
  - `lib.rs`: an import sorts the whole file in memory (about 1 GB peak for the US `l_LMpriv`).
  - `lib.rs`: a lookup reads at most 100 000 rows per index file, so a wide tolerance in a dense band can miss far-away entries.

## Rule for including a country

A country is included only if (a) its terms explicitly allow reuse (an open licence, public domain, or an explicit "free for any purpose" grant) **and** (b) it publishes a bulk download or a documented API meant for reuse. Interactive search pages are never scraped and bot checks are never bypassed: a page that answers automated requests with 403 counts as "not reachable".

Nothing is shipped with RustSDR. Each dataset is downloaded only when the user presses Download (app) or runs `rustsdr licences download <country>` (CLI), with the plain User-Agent `RustSDR`; no user data is sent.

## Decision table

| Country | Register / publisher | Open terms? | Bulk/API? | Decision |
|---|---|---|---|---|
| USA | FCC Universal Licensing System (ULS) public access files | Yes: US government work, public domain (data.gov lists the licence as https://www.usa.gov/government-works) | Yes: weekly zip files at data.fcc.gov | **Included** |
| Canada | ISED Spectrum Management System, Authorization Data Extract (TAFL) | Yes: "Open Government Licence - Canada" (https://open.canada.ca/en/open-government-licence-canada), stated on the open.canada.ca record | Yes: monthly CSV zip | **Included** |
| Finland | Traficom open data, radio and TV stations | Yes: Traficom's open-data page says the data "can be freely used by anyone for any purpose, as long as the original source of the data is mentioned"; its file datasets name CC BY 4.0 | Yes: documented OData v4 API (opendata.traficom.fi, Swagger) | **Included** (broadcast stations only) |
| Denmark | SDFI / Digitaliseringsstyrelsen frekvensregister | No open licence found | No: the register is an interactive map search; the only public API (`findKanalerAPI.php`) returns free wireless-microphone channels for a position, not licences | **Not downloaded.** Signal Analysis asks it live, one search per click, through the result page its own form opens (`Result.aspx?SFS=…&SFE=…`, MHz with a decimal comma); nothing is stored |
| Australia | ACMA Register of Radiocommunications Licences (spectra_rrl.zip) | Custom ACMA licence, not an open licence: accepted at download, forbids reproducing natural persons' client information in derivative works and copying except as allowed | The download page answers automated requests with 403 and the old host `web.acma.gov.au` no longer resolves | **Dropped** |
| UK | Ofcom Wireless Telegraphy Register | Yes: OGL v3 on data.gov.uk | Only a 2017 snapshot (75 MB CSV) is reachable; Ofcom's current open-data page answers automated requests with 403 | **Dropped** (data 9 years stale; current page bot-blocked) |
| New Zealand | RSM Register of Radio Frequencies | No: Crown copyright, reproduction for "personal or in-house use"; Spectrum Search Lite frozen (no longer updated) | API needs a subscription approved by RSM, 900 requests/min, no bulk export | **Dropped** |
| Ireland | ComReg Siteviewer | No licence stated | Interactive map only (fixed links and earth stations first) | **Dropped** |
| Norway | Nkom | Not found | No open frequency register download found (Nkom's datasets page is market statistics) | **Dropped** |
| Sweden | PTS (radiotillstand.pts.se, Sitesök) | Not found | Interactive search only | **Dropped** |
| Germany | Bundesnetzagentur | No; BNetzA treats assignment details as business secrets | Only per-band holder PDFs and broadcast transmitter lists | **Dropped** |
| Netherlands | RDI Antenneregister | Not found | Interactive only; a data.overheid.nl request for a bulk export is open; `opendata.antennebureau.nl` registration has ended | **Dropped** |
| Croatia, Serbia | HAKOM RF spectrum database, RATEL database | Not checked in depth | Interactive search pages | **Dropped** (interactive only) |

## Datasets used

### USA: FCC ULS (public domain)

- Files (weekly, Sunday; ETag and Last-Modified supported, so an unchanged file is not downloaded again). Sizes:

| File | Radio service group | Size |
|---|---|---|
| `https://data.fcc.gov/download/pub/uls/complete/l_LMpriv.zip` | Land mobile, private (business, industrial, public safety) | 426 MB |
| `…/l_LMcomm.zip` | Land mobile, commercial | 82 MB |
| `…/l_LMbcast.zip` | Broadcast auxiliary | 7.8 MB |
| `…/l_paging.zip` | Paging | 6.9 MB |
| `…/l_coast.zip` | Coast and ground (marine and aviation ground stations) | 10 MB |

  Not used: `l_amat.zip` (amateur service, excluded on purpose), `l_gmrs.zip` (individuals), `l_micro.zip` (211 MB, point-to-point microwave mostly above SDR range).
- Each zip holds pipe-separated `.dat` files, no header, one record per line. Field positions (1-based), checked against a real `l_paging.zip`:
  - `HD` header: 2 unique system id, 5 call sign, 6 licence status (`A` active), 7 radio service code, 9 expiry date (MM/DD/YYYY).
  - `EN` entity: 2 id, 6 entity type (`L` licensee), 8 entity name, 9 first name, 11 last name, 24 applicant type (`I` individual). Phone, e-mail, street address (13–20) are **not read**.
  - `LO` location: 2 id, 9 location number, 13 city, 15 state, 20–23 latitude d/m/s/N-S, 24–27 longitude d/m/s/E-W. Street address (12) is **not read**.
  - `FR` frequency: 2 id, 7 location number, 9 station class, 11 frequency assigned (MHz), 12 upper band edge (MHz).
- Kept per FR row of an active licence: frequency, licensee, radio service, city/state, coordinates, call sign, expiry. Bandwidth is in `EM` (emission designator) and is not joined (memory). For an individual licensee (applicant type `I`) only the name and town are kept, no coordinates.

### Canada: ISED TAFL (Open Government Licence – Canada)

- `https://www.ic.gc.ca/engineering/SMS_TAFL_Files/TAFL_LTAF.zip`, all services, monthly, 64 MB zip (425 MB CSV, 899 473 rows when checked). ETag and Last-Modified supported.
- One CSV, UTF-8 with BOM, all fields quoted, 61 columns, no header. Field description: `tafl_description_ltaf.pdf` on ised-isde.canada.ca. Columns used: 1 TX/RX, 2 frequency (MHz), 11 occupied bandwidth (kHz), 32 station location, 40 province, 41/42 latitude/longitude (WGS84), 48 authorization number (the licence id; receive rows have no call sign), 49 service (1 broadcast, 2 fixed, 3 land mobile, 5 maritime, 8 aeronautical, 9 satellite, 85 spectrum licence), 52 status (`G` granted, `P`, `11`–`16` kept; cancelled and not granted dropped), 55 licensee name.
- Not read: 54 account number, 56 licensee address. The licensee name sometimes carries a contact person ("…-Attn: <name>"): that part is cut off. Station location is sometimes a street address ("305 SOURIS AVE, WEYBURN, SK", "KINGSTON, ON (1124 MACADOO LANE)"): bracketed parts and comma-separated parts that contain a digit are dropped, and the province is used when nothing is left. Street names without a number can slip through.

### Finland: Traficom open data (free use with attribution)

- `https://opendata.traficom.fi/api/v13/Radioasematiedot` (FM radio, 2 352 stations, 6.6 MB JSON) and `…/TVAsematiedot` (TV, 1 066 stations, 3.0 MB). Daily. The server does not answer HEAD or conditional GET; both are re-downloaded on Update.
- Fields used: `Frequency` (Hz), `StationName`, `Municipality`, `Latitude`/`Longitude` (text `62N5005` = 62°50′05″N, `23E5608` = 23°56′08″E), `LicenseNumber`, `LicenseOwner`, `EndingDate`. Licensees are broadcasting companies.

## Local index

`<config>/licences/<country>/<file>.tsv`, one per source file, sorted by frequency, one line per (frequency, licensee, service, place) after removing duplicates:

`freq_hz  bandwidth_hz  licensee  service  town  lat  lon  licence_id  expiry` (tab-separated; empty = unknown).

The ETag / Last-Modified of each download is kept next to it (`<file>.etag`) for the next conditional GET. Raw downloads are deleted after import. Lookup binary-searches each sorted file, so nothing is loaded into memory.

## Open questions

- Australia could be added later as an import of a file the user downloads themselves after accepting ACMA's terms, if natural persons can be filtered out (client type).
- UK: revisit if Ofcom publishes a current WTR extract at a URL that serves automated clients.
- Wide licences (TV, 8 MHz) are matched on their centre frequency ± tolerance only.
  Still open: this is how `lookup` works now. The bandwidth column is not used for matching.
