# Förbättringsplan för spotweb 2

Uppdaterad 25 dec 2026 (2.17.2). Bygget, clippy och de 199 testerna är gröna. Den här versionen bygger på
genomgångar av koden och på `/api/v2/status` och det publika API:et på spot.56k.guru den 17 dec.

P0 är fel som påverkar data, P1 bör göras snart, P2 är nästa större steg och P3 görs när det finns tid. Varje punkt
är tänkt att bli en egen PR. Numreringen behålls från tidigare versioner av planen, så att PR:er och commits som
hänvisar till en punkt fortfarande stämmer. Det som är klart finns sammanfattat längst ner. Detaljerna finns i
PR:erna och i git-historiken.

## Att göra

### P0 – Fel

Inga kända just nu (punkt 60 är rättad i 2.11.1, se Klart).

### P1

Inget kvar just nu (punkt 61 är utredd, se Klart).

### P2 – Ny data från ENTSO-e

Inget kvar just nu (punkt 54 är klar i 2.15.0, se Klart).

### P3

56. **Obalanspriser (A85) och reglerkraft**, för den som vill fördjupa sig. Nischat, men enkelt att lägga till som
    ett eget kort och ett eget jobb, på samma sätt som prognoserna (punkt 50).
63. **Manuellt val av tema** (ljust/mörkt/system) i inställningarna. I dag följs bara `prefers-color-scheme`
    (punkt 22).

### Strukna

- **49 och resten av den automatiska nyhetsspalten (59 c–e):** i 2.9.0 togs de genererade nyheterna bort.
  Nyheter kommer nu bara från en extern skribent via den lokala nyhetstjänsten (`docs/news.md`). Regler för
  magasin, kärnkraft, flaskhalsar, veckosammanfattning och gruppering av områden är skribentens sak. Spotweb
  levererar datan genom `/api/v2/local/` (prognoserna i punkt 50 finns sedan 2.13.0, punkt 54 ovan).
- **`spotweb news --dry-run`** och backtest av gränser: behövs inte utan egna regler.

## Att följa upp i driften

- **LT saknar priser för 29 nov.** Prisjobbet frågar varje timme men får inget, medan LV och EE är kompletta och
  tidigare dygn är kompletta (96 kvartar). Det är troligen ett glapp hos ENTSO-e. Kontrollera att datan kommer.
  Hälsokontrollen kräver morgondagens priser först efter 15:00 (från 2.11.1, tidigare 14:00), eftersom de ibland
  kommer sent.
- **Flöden:** alla gränser utom IT-CNOR–IT-SARD (SACOI) har data, även DE-LU och GB. Kontrollera om ENTSO-e alls
  publicerar A11 för den gränsen, och ta annars bort den ur `BORDERS`.
- **Planerade flöden (52):** vilka gränser som svarar på A09 och A61 efter införandet av flödesbaserad
  kapacitetsberäkning, och om A09 behöver `A05` i stället för `A01` någonstans. Senaste körningen: 178 anrop, 122
  kompletta.
- **Magasin (51):** IT-Nord, LV och CH svarar. CH ligger en vecka efter de andra. Kontrollera efter första körningen med 2.11.1
  (10:35) att `change` inte längre är 0,0 och att `week` är förra veckan.
- **Prognoser (50):** kontrollera efter första dygnet vilka områden som svarar på A65 och A69 med processType A01,
  och att vind och sol finns för imorgon efter 18:20-körningen. Kortet och residuallasten bygger på riktiga svar,
  som inte har kunnat testas härifrån (punkt 11).
- **Kärnkraft (54):** kontrollera efter första körningen av `installed` (04:40) att A68 svarar för SE, FI och de
  andra länderna med kärnkraft, och att reaktorernas namn i avbrotten ser rimliga ut i kortet.
- **Delning av kartan (57):** hur förhandsbilden `/og/map.png` ser ut i Facebook, LinkedIn, X, WhatsApp och Slack
  (Facebook Sharing Debugger, LinkedIn Post Inspector), att delningsmenyn med bild fungerar i Safari på iPhone, och
  delningar per kanal i statistiken (`utm_campaign=map`).
- **Väder (från 2.17.0):** kontrollera efter första körningen av `weather` att MET Norway svarar för alla punkter
  (ingen 403, alltså att `User-Agent` godtas), att `/api/v2/local/weather` har hela dygn för imorgon i alla områden,
  och hur långt fram timvärdena räcker innan stegen blir sex timmar. Testerna bygger på en handskriven fixtur i
  MET:s dokumenterade format, inte på ett riktigt svar.
- **Avbrott i överföringsnätet (från 2.17.0):** första körningen 25 dec tog 13 minuter för 150 riktningar utan fel
  (130 notiser, 40 makulerade), och oplanerade avbrott (A54) finns nu i riktiga svar (Skagerrak 1, Viking Link).
  Kontrollen visade tre brister som rättades i 2.17.1: platshållarvärden (9 999 699 MW), inget normalvärde att
  jämföra med när ett stopp varat länge (SE4–PL 0 MW), och kommande nollor i en pågående notis. Kvar att bevaka:
  på tre gränser låg den planerade handeln över notisernas värde (DK1→NO2, NL→NO2, FI→SE3), så notiserna anger inte
  alltid gränsens hela kapacitet. Fixturen `a78-no2-de-lu.zip` är handbyggd: hämta en riktig med
  `scripts/fetch-entsoe-fixtures.sh --only a78`.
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
(47), mer i kartpanelen (48), vattenmagasin A72 (51), planerade flöden och kapacitet A09/A61 (52),
förnybart, fossilfritt och CO₂ som kartlager (53), `flow` med timmedel efter 90 dagar (55) och kompaktare huvud på
mobil (58).

**2.11.1:** magasinen sparar bara veckor som har slutat och fyller inte ut efter sista punkten, och jobbet
ersätter de senaste 8 veckorna, så de påhittade veckorna försvinner (60). 400-svar från API:t loggas (61, första
delen). `/sv/se3`, `/SV/SE3`, `/sv/SE3/` och `/elomrade/se3` omdirigeras permanent till `/sv/SE3` (62). Borttagna
jobb visas inte i statusen (64). Hälsokontrollen väntar på morgondagens priser till 15:00.

**2.12.0:** lagerväljaren på kartan är ikonknappar i kartans hörn, zonpanelen har en tydlig knapp "Mer om
<område>" överst och visar snittet för månaden hittills och förra månaden. Ny `/api/v2/local/month` för skribenten:
månadens snitt mot förra månaden, samma dagar förra månaden, samma månad i fjol och högsta/lägsta sedan.

**2.13.0 – prognoser (punkt 50):** nytt jobb `forecasts` (10:20, 18:20, 20:20) hämtar förbrukningsprognos (A65)
och vind- och solprognos (A69) för idag och imorgon per område, sparas i `forecast` i 90 dagar. Områdessidan har ett
kort med förbrukning, vind, sol och residuallast mot priset per timme (imorgon när vind och sol har kommit, annars
idag). Ny `/api/v2/forecast`, och `forecast` i `/api/v2/local/zones` och `day` för skribenten. A71 (total
produktionsprognos) togs inte med.

**Senare (2.6–2.11):** 8 nya länder och italienska, polska och portugisiska (#80, 12 språk), växelkursen på en
andra axel i långtidsdiagrammen (#84, #86), nyhetstjänsten för en extern skribent med `/news`, Atom, sitemap och
`/api/v2/news` (#87, #88), den stängda lokala API:n `/api/v2/local/` (#89), siffror i sjusegmentsstil (#83),
AI-märkning av nyheter, ny favicon och og:image (#93) och engelsk reserv i nyhetsrutorna (#94).

**2.13.1 – fixturer från ENTSO-e (punkt 11):** riktiga svar hämtas med `scripts/fetch-entsoe-fixtures.sh` och fuzzas
(värden ±15 %, påhittade anläggningar och id:n) till `tests/fixtures/entsoe/`: A44 i 15 minuter, A75, A65, A72, A11,
A09, A61, kvittens utan data och zip:ar med A80/A77. Testerna ligger i `fixture_tests` i `src/entsoe.rs`, och hur de
uppdateras står i `docs/testing.md`. A61 för SE3→FI svarar "no matching data" (flödesbaserad gräns), och A61 för
DK1→DE-LU har en enda punkt som fylls ut till hela dygnet.

**2.14.0 – kärnkraft (punkt 54, första delen):** nytt jobb `installed` (04:40) hämtar installerad effekt per kraftslag
(A68) till tabellen `installed`, för i år eller i fjol tills årets är publicerat. Kortet "Kärnkraft i …" på lands- och
områdessidorna visar tillgänglig av installerad effekt, produktionen nu och vilka reaktorer som är ur drift (per
enhet räknas det största avbrottet, och A77/A80 läggs inte ihop).

**2.14.0 – dela kartan (punkt 57):** delningsknappen i kartans huvud. På telefoner öppnas systemets delningsmeny med
kartan som bild, en text med valt områdes pris och länken (också i texten, eftersom en del appar tappar `url` när en
fil delas). På datorn öppnas delningsmenyn (kopiera länk, e-post, WhatsApp, Facebook, X, LinkedIn) med "Ladda ned
bild" och "Kopiera bild". Länken öppnar kartan som den delades (`?view=…&layer=…&at=…#SE3`) och har
`utm_source=share&utm_medium=<kanal>&utm_campaign=map`. `/og/map.png` ritas på servern med resvg (dagens pris i
varje område, Norden eller Europa, i besökarens språk och valuta) och är startsidans `og:image`; övriga sidor har
kvar `/img/og-image.png`. Kostnad: binären +3,7 MB (typsnitt 0,8 MB), releasebygget cirka 40 s längre, 45–55 ms
per bild som cachas en kvart.

**2.14.1–2.14.3:** knappen "Dela som bild" på kartan och länken bara en gång när en bild delas (#104), områdesväljaren
som rubrik i kartpanelen och delningsknappen till vänster på telefoner (#105), beroenden uppdaterade (#106) och
timeout för jobbet `schedules` höjd till 3600 s, eftersom det tog 1 730 s och slog i gränsen på 1 800 s när ENTSO-e
var långsam (#107).

**Hemligheter (#109, #110):** ENTSO-e-token syntes i felmeddelanden i `/api/v2/status`. All maskering finns nu i
`src/secrets.rs`: kända tokens registreras vid start, varje loggrad maskeras och jobbens meddelanden sparas och visas
bara som `secrets::Public` (maskerade och utan querysträngar). Gamla rader maskeras när de läses.

**2.15.0 – kärnkraft och vind/sol för skribenten (punkt 54, resten):** `/api/v2/local/zones` har `nuclear` per land
(samma sammanfattning som kortet), `installed` per område och `utilization` för vind och sol (nu mot installerad
effekt). Produktionen nu i kärnkraftskortet visades aldrig, eftersom produktionen söktes på områdets namn i stället
för dess id (`BZN|SE3`); det är rättat.

**Punkt 61 – 400-svar från API:t, utredd 17 dec, ingen ändring:** siffran 60 % var fel. Loggen på core 30 nov–17 dec
visade 0,3 % av anropen till `/api/v2/spot` (387 av 123 035 sedan en omstart), 465–542 400-svar per dygn. 96 % kom
från en enda Home Assistant-klient som frågar var tredje minut med `startDate=2026-12-1` (utan inledande nolla). Resten,
cirka 320, var gissade url:er (`start`/`end`, `month=`, `date=`, hela frågan url-kodad, ISO-perioder). Beslut: datum
utan nolla och `start`/`end` godtas inte. Samma klient skickar `interval=PT60M`, som gav en tom lista för innevarande
månad; rättat i 2.15.0 (se nedan).

**2.15.0 – `interval` för grupperade perioder:** `period=monthly` (och daily, weekly, yearly, total) med
`interval=PT60M` gav en tom lista för dagar med bara kvartspriser, alltså hela innevarande månad. Nu används det
dagen har när den saknar den begärda upplösningen, så månaden blir ett löpande snitt. `hourly` och `minimum` gör som
förut.

**2.16.0 – utblick för skribenten (#116):** ny `/api/v2/local/outlook` med tillgänglig kapacitet per kraftslag (A68 minus avbrotten i
A77/A80) och planerat utbyte per granne (A09, med kapaciteten i A61) för ett dygn, normalt imorgon, jämfört med dygnet
före. Bygger på det som redan hämtas, så inga nya anrop till ENTSO-e. Avbrotten hämtas 08:05 och,
från 2.16.0, även 14:10 så att de är färska när skribenten körs 15:16. `outages_updated` visar hur gamla de är.

**2.17.0 – härdning efter genomgång 24 dec (#118, #132, #134, #138, #139):** cachen har en gräns i byte per realm (32 MiB, nycklar och
viktade värden) utöver gränsen på 5 000 poster, och för stora värden lagras inte. `interval` måste vara en upplösning
(`PT15M`, `PT60M`, …) eller `auto`, annars 400. `/api/v2/news` godtar bara kända länder och riktiga datum, och äldre
sidor (`before`) och enskilda dagar läses utan cache. `/news/{id}` slår bara upp sådant som kan vara ett id.
`/api/v2/month` godtar månader från historikens start till innevarande månad. Maskeringen av hemligheter i loggen
tålde inte flerbytestecken direkt efter ett nyckelord (`token=åäö`) och fick då loggraden att krascha; rättat.
Jämförelserna i `/api/v2/month`, `/api/v2/local/month` och `/api/v2/local/day` läser en gemensam historik per område
(till och med i övermorgon) i stället för en egen per efterfrågad månad eller dag, så äldre månader och dagar
besvaras ur det som redan är laddat (#121). Nyhetslänkarna i `/sitemap.xml` cachas i tio minuter (realm `news`, töms
när en nyhet läggs till eller tas bort) i stället för en fråga per land vid varje hämtning, och rate limitern går
igenom alla klienter högst en gång per sekund när tabellen är full, inte vid varje anrop (#123). Den lokala
nyhetstjänsten kräver `SPOTWEB_NEWS_TOKEN` på minst 16 tecken för alla skrivningar och allt under `/api/v2/local/`;
utan den startar sajten som vanligt men nyhetstjänsten svarar 503 (#124). `/api/v2/status` visar bara vilken sorts
fel ett jobb fick (`failed: timeout`, `upstream_timeout`, `rate_limited`, `unauthorized`, `connection`, `http_5xx`
…), aldrig feltexten, som finns i loggen och i tabellen `job_run` (#125).

**2.17.0 – väder för skribenten (#133):** nytt jobb `weather` (var tredje timme) hämtar MET Norways prognos
(Locationforecast 2.0, CC BY 4.0) för 1–6 orter per område, cirka 80 anrop per körning, och sparar timmar (`weather`, 45
dagar) och en sammanfattning per lokalt dygn (`weather_day`, sparas för gott). Ny `/api/v2/local/weather`: temperatur,
vind, nederbörd och moln för ett dygn, cirka nio dygn framåt och jämfört med dygnen före (kallaste/varmaste sedan).
Första källan som inte är ENTSO-e eller ECB: skribenten måste ange MET Norway som källa. Kräver `SPOTWEB_PUBLIC_URL`
eller `SPOTWEB_WEATHER_CONTACT`, men ingen ENTSO-e-token. MET valdes i stället för Open-Meteo, vars fria nivå inte
får användas på en sajt med annonser.

**2.17.0 – avbrott i överföringsnätet för skribenten (#136):** nytt jobb `transmission` (06:15 och 11:15)
hämtar ENTSO-e A78 för båda riktningarna av varje gräns, från igår till 15 dagar framåt, och sparar aktiva notiser
(`transmission_outage`, 120 dagar; makulerade tas bort). Ny `/api/v2/local/transmission`: per område och riktning vad
som är ur drift ett dygn och de 14 dagarna efter, med kapaciteten som enligt notiserna finns kvar. Notiserna anger
kvarvarande kapacitet, inte bortfall eller normalvärde, så svaret jämför med det högsta någon notis angett på 90
dagar och med den planerade handeln (A09): planerar marknaden mer än notisen säger finns, ska notisen inte bli en
nyhet. Fixturskriptet fick samtidigt en rättning (`-42 days` efter ett klockslag tolkas som tidszon av nyare `date`).

**Ej släppt – nyheter på startsidan:** rutan visade bara nyheter utan land så snart det fanns fyra sådana, hur gamla
de än var, så svenska besökare såg bara äldre nyheter på engelska. Nu blandas nyheter om Europa, om landet för valt
elområde och på besökarens språk (se `docs/news.md`). Byts elområdet till ett annat land hämtas rutan om via
`/news/latest`.

**2.17.2 – morgondagens priser hämtas om tills dygnet är helt:** prisjobbet avgjorde om morgondagen var klar bara
på den senast lagrade raden. De italienska zonerna fick 22–25 dec först var fjärde kvart (24 av 96, den sista
klockan 23:00), så jobbet frågade inte igen förrän dygnet hade börjat och luckkontrollen för i dag tog vid. Under
tiden var `healthy` falskt och skribenten hoppade över Italien. Nu gäller samma fullständighetskontroll för i morgon
som för i går och i dag. ENTSO-e hade hela dygnet senare samma kväll; varför det första svaret var glest är inte känt
(svaret sparades inte).

**2.17.1 – rättningar av avbrotten i överföringsnätet:** efter kontroll mot riktig data i produktion.
Platshållarvärden (över 100 000 MW, t.ex. 9 999 699) räknas inte som kapacitet, varken när notiser tolkas eller när
redan lagrade läses. `/api/v2/local/transmission` jämför nu med `reference_mw`, det högsta av vad notiserna angett på
90 dagar och det högsta uppmätta flödet i riktningen på 365 dagar (`below_reference_mw` ersätter
`below_highest_mw`), visar dagen före och förändringen mot den (`prev_day`, `change_mw`), och tar i `ahead` med
pågående arbeten som anger lägre värden längre fram (`ongoing`, `lowest_from`).

**2.17.0 – året för skribenten (#135):** ny `/api/v2/local/year` med årets snitt per område hittills, mot
förra året (hela året och samma dagar), högsta/lägsta år sedan, billigaste och dyraste dag och månad, månadernas
snitt och antal dagar med negativa priser. Tänkt för årskrönikor vid årsskiftet och för "året hittills" under året.
Bygger på samma historik som månads- och dagsjämförelserna.
