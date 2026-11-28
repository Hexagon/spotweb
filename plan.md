# Förbättringsplan för spotweb 2

Uppdaterad 28 nov 2026 (2.11.0). Bygget, clippy och de 122 testerna är gröna. Den här versionen bygger på
genomgångar av koden och på `/api/v2/status` och det publika API:et på spot.56k.guru samma dag.

P0 är fel som påverkar data, P1 bör göras snart, P2 är nästa större steg och P3 görs när det finns tid. Varje punkt
är tänkt att bli en egen PR. Numreringen behålls från tidigare versioner av planen, så att PR:er och commits som
hänvisar till en punkt fortfarande stämmer. Det som är klart finns sammanfattat längst ner. Detaljerna finns i
PR:erna och i git-historiken.

## Att göra

### P0 – Fel

60. **Vattenmagasinen får en påhittad vecka.** I produktionen har alla områden ett värde för vecka 48, som inte är
    slut ännu, och det är exakt samma som för vecka 47. Därför visar `change` alltid 0,0 och `week` en vecka för
    mycket (SE2, NO2, FI, ES med flera; CH ligger en vecka efter och har samma sak för vecka 47). Trolig orsak: jobbet
    `reservoirs` frågar fram till "nu". ENTSO-e svarar då med en `Period` som går till slutet av innevarande vecka.
    `period_points` fyller ut curveType A03 till periodens slut, vilket behövs för priserna (punkter som utelämnas
    upprepar föregående värde), och fyller därför i den opublicerade veckan med förra veckans värde. Åtgärd:
    - Spara bara veckor som har slutat (`start + 7 dygn <= nu`), eller fyll inte ut efter sista punkten för A72.
    - Ta bort de påhittade raderna som redan finns. De skrivs över först när den riktiga veckan publiceras, och
      sedan uppstår en ny påhittad vecka efter den.
    - Ett test med ett A72-svar där perioden är längre än punkterna, gärna ett riktigt svar (punkt 11).

### P1

11. **Testa ENTSO-e-parsningen mot riktiga svar.** Spara XML-svar från produktionen under `tests/fixtures/`: A44 med
    15-minutersupplösning, A75, A65, A11, A72 (se punkt 60), A09/A61 (punkt 52 behöver fortfarande kontrolleras mot
    riktiga svar) och en zip med A77/A80. Det kräver en ENTSO-e-token, så det görs lättast på servern, t.ex. med ett
    litet `spotweb fetch-fixture`-kommando eller med curl. Dagens tester använder handskrivna XML-snuttar.
61. **60 % av anropen till `/api/v2/spot` svarar 400.** Sedan omstarten 19:21 har 71 av 117 anrop fått 400. Det kan
    vara gamla 1.x-klienter eller Home Assistant-mallar med parametrar som 2.x inte godtar. Exempel som ger 400 i dag:
    bara `startDate`, datum som millisekunder och `period=raw`. Åtgärd: logga orsaken och querysträngen (utan IP) på
    info-nivå för 400-svar under `/api/`, eller sätt `SPOTWEB_ACCESS_LOG=1` en tid. Bestäm sedan om något ska godtas
    igen eller bara dokumenteras. Detsamma gäller `/{country}` (150 av 193 svarar 4xx), men där är det troligen
    sökrobotar.

### P2 – Ny data från ENTSO-e

50. **Prognoser för imorgon:** förbrukningsprognos day-ahead (A65, processType A01), vind- och solprognos (A69,
    processType A01), och eventuellt den totala produktionsprognosen (A71). De förklarar morgondagens priser: lite vind
    och hög förbrukning ger dyrt. Nytt jobb efter publiceringen (cirka 18:00 CET), nya tabeller och ett diagram på
    områdessidan som visar morgondagens pris mot residuallasten (förbrukning minus vind och sol). Det blir ungefär 2–3
    anrop per område och dygn. Datan bör också finnas i `/api/v2/local/zones` och `day`, eftersom nyhetsskribenten
    saknar den i dag.
54. **Installerad effekt (A68, årligen) och tillgänglig kärnkraft.** Med installerad effekt kan utnyttjandet visas
    ("vind 3,1 av 16 GW"). Avbrotten som redan hämtas räcker för en sammanfattning: "Kärnkraft: 5,9 av 7,0 GW
    tillgänglig, Forsmark 3 i revision". Bör också finnas i den lokala API:n för skribenten.

### P3

56. **Obalanspriser (A85) och reglerkraft**, för den som vill fördjupa sig. Nischat, men enkelt att lägga till som
    ett eget kort när jobben ändå byggs ut för punkt 50.
57. **Spara kartan som bild** för delning: PNG från SVG:n i klienten, med teckenförklaring och tidpunkt. Kan senare
    återanvändas som delningsbild för nyheter.
62. **Vänligare adresser:** permanent omdirigering av `/sv/se3` och `/sv/SE3/` till `/sv/SE3`, som i dag ger 404.
    Kolla först i loggen (punkt 61) vilka adresser som faktiskt efterfrågas.
63. **Manuellt val av tema** (ljust/mörkt/system) i inställningarna. I dag följs bara `prefers-color-scheme`
    (punkt 22).
64. **Borttagna jobb visas i statusen.** `/api/v2/status` visar fortfarande jobbet `news` från före 2.9.0, eftersom
    det listar senaste raden per jobb i `job_run`. Det försvinner av sig självt när raden rensas efter 30 dagar, men
    det är enkelt att bara visa jobb som finns.

### Strukna

- **49 och resten av den automatiska nyhetsspalten (59 c–e):** i 2.9.0 togs de genererade nyheterna bort.
  Nyheter kommer nu bara från en extern skribent via den lokala nyhetstjänsten (`docs/news.md`). Regler för
  magasin, kärnkraft, flaskhalsar, veckosammanfattning och gruppering av områden är skribentens sak. Spotweb
  levererar datan genom `/api/v2/local/` (punkt 50 och 54 ovan).
- **`spotweb news --dry-run`** och backtest av gränser: behövs inte utan egna regler.

## Att följa upp i driften

- **LT saknar morgondagens priser (28 nov, 22:54 UTC).** `healthy: false`. Prisjobbet frågar varje timme men får
  inget, medan LV och EE är kompletta. Tidigare dygn är kompletta (96 kvartar), så det är troligen ENTSO-e. Kontrollera
  att datan kommer, och att varningen försvinner av sig själv.
- **Flöden:** alla gränser utom IT-CNOR–IT-SARD (SACOI) har data, även DE-LU och GB. Kontrollera om ENTSO-e alls
  publicerar A11 för den gränsen, och ta annars bort den ur `BORDERS`.
- **Planerade flöden (52):** vilka gränser som svarar på A09 och A61 efter införandet av flödesbaserad
  kapacitetsberäkning, och om A09 behöver `A05` i stället för `A01` någonstans. Senaste körningen: 178 anrop, 122
  kompletta.
- **Magasin (51):** IT-Nord, LV och CH svarar. CH ligger en vecka efter de andra. Följ upp efter punkt 60.
- **Backup:** kontrollera att den nattliga backupen och kopian till en annan maskin körs (syns inte i statusen).
- Bekräftat 28 nov: alla jobb körs och lyckas, och prisjobbet hoppar över kompletta områden (38 av 39 vid 22:00).

## Klart

Kort sammanfattning, med PR där den är känd.

**2.0.x – drift och prisjobb (punkt 1–10, 12–24):** valutakursen kontrolleras på `period` (1), ingen ANSI i
journalen (2), systemd-drop-in för ≥ 247 (3), prisjobbet hoppar över kompletta dygn (4), nya försök per område (5),
status `partial` med `failures` (6), 3 samtidiga anrop och 60 s timeout (7), 599 loggas som upstream timeout (8),
förlopp per område i loggen (9), `PRAGMA optimize` och cachen värms efter jobben (10), `healthy`/`problems` och
`/healthz/data` (12), statistik per route (13), backup med restic/rclone (14), cargo deny och Dependabot (15, #65),
städade releaser (16), alla sidor översatta (17), strikt CSP och tillgängliga diagram (18), ETag/304 (19),
`/api/v2/cheapest` (20), NL och Baltikum (21, #47), ljust tema (22), signerad Docker-image i GHCR (23, #65) och jiff
i stället för chrono (24).

**Genomgång efter 2.2.0 (punkt 25–42, #58–#65, #78):** Webpulse konfigurerbart (25), avbrutna jobb markeras
`interrupted` (26), avbrott med `docStatus` och flera TimeSeries (27) och rensning efter 90 dagar (28), `unwind`
i stället för `abort` (29), delad laddning i cachen (30), begränsning av API-anrop (31), ApexCharts bara där det
behövs (32), filhash i `?v=` (33), mimalloc för musl (34), backupen kontrolleras (35), varning utan
`SPOTWEB_PUBLIC_URL` (36), cachade beroenden i Docker (37), misslyckade anrop cachas inte i klienten (38), okänt
område ger fel (39), alla variabler dokumenterade (40), 503 i stället för 408 (41) och uppdatering utan omladdning
av sidan (42, #78).

**Kartan och mer data (punkt 43–48, 51–53, 55, 58):** import/export på område och land (43), pilar med riktning,
rörelse och tooltip (44), fri zoom och anpassade etiketter (45), tidsreglage (46), minsta spännvidd i färgskalan
(47), mer i kartpanelen (48), vattenmagasin A72 (51, men se punkt 60), planerade flöden och kapacitet A09/A61 (52),
förnybart, fossilfritt och CO₂ som kartlager (53), `flow` med timmedel efter 90 dagar (55) och kompaktare huvud på
mobil (58).

**Senare (2.6–2.11):** 8 nya länder och italienska, polska och portugisiska (#80, 12 språk), växelkursen på en
andra axel i långtidsdiagrammen (#84, #86), nyhetstjänsten för en extern skribent med `/news`, Atom, sitemap och
`/api/v2/news` (#87, #88), den stängda lokala API:n `/api/v2/local/` (#89), siffror i sjusegmentsstil (#83),
AI-märkning av nyheter, ny favicon och og:image (#93) och engelsk reserv i nyhetsrutorna (#94).
