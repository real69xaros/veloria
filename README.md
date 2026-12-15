# Veloria

<img src="assets/logo.svg" width="72" alt="">

Μικρός browser σε Rust πάνω στο WebView2 (Chromium), φτιαγμένος για λίγη RAM. Παίρνει ιδέες και από τον Firefox και από τον Chromium/Edge.

## Build & run

```powershell
cargo build --release
.\target\release\veloria.exe                      # ανοίγει την αρχική σελίδα
.\target\release\veloria.exe https://a.com b.com  # κάθε URL σε δικό του tab
cargo test                                              # unit tests
```

Χρειάζεται MSVC toolchain (το `rust-toolchain.toml` το διαλέγει) και το WebView2 runtime (υπάρχει ήδη στα Windows 11).
Τα debug builds ανοίγουν και κονσόλα, για να φαίνονται τα σφάλματα. Με `FW_DEBUG_STATS=1` γράφει τα στοιχεία του task manager στο `stats.json`. Με `FW_DEBUG_PORT=9333` ανοίγει το DevTools protocol (μόνο για δοκιμές).
Με `FW_DATA_DIR=<φάκελος>` χρησιμοποιεί άλλον φάκελο δεδομένων. Οι δοκιμές πρέπει να τρέχουν πάντα έτσι, αλλιώς ένα script που κλείνει WebView2 processes κλείνει και τα processes ενός ανοιχτού παραθύρου.

Αν πέσει η μηχανή WebView2, ο browser ξανανοίγει μόνος του με τα ίδια tabs. Αν κρασάρει ένα tab, ξαναφορτώνει.

## Linux

Σε Linux το Veloria τρέχει πάνω στο **WebKitGTK** (η μηχανή του GNOME Web / Safari), γιατί το WebView2 υπάρχει μόνο στα Windows. Δουλεύει σε X11 και Wayland.

```bash
# Arch / CachyOS / Manjaro
sudo pacman -S --needed rust base-devel webkit2gtk-4.1 gtk3 libsoup3
# Debian / Ubuntu
sudo apt install cargo build-essential libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev
# Fedora
sudo dnf install cargo gcc webkit2gtk4.1-devel gtk3-devel libsoup3-devel

cargo build --release
./target/release/veloria --install   # ~/.local/lib/veloria, ~/.local/bin/veloria, μενού εφαρμογών
veloria --uninstall                  # τα δεδομένα μένουν στο ~/.local/share/veloria
```

Το `rust-toolchain.toml` ζητάει MSVC: σε Linux χρησιμοποίησε το Rust της διανομής ή `cargo +stable build`.

Τι αλλάζει σε σχέση με τα Windows:

| | Windows (WebView2) | Linux (WebKitGTK) |
|---|---|---|
| Adblock στο δίκτυο | `WebResourceRequested` + adblock-rust | Οι ίδιες λίστες γίνονται content filters του WebKit (κανόνες Safari, ~150k) |
| Scriptlets / YouTube ads | Ναι | Ναι (user script ανά site) |
| Απόκρυψη στοιχείων | Ανά site + γενικοί κανόνες ανά κλάση | Ανά site + γενικοί κανόνες μέσα στο content filter |
| Επεκτάσεις Chrome (Bitwarden, SponsorBlock) | Ναι | **Όχι**: το WebKitGTK δεν τρέχει επεκτάσεις Chrome |
| Password manager | Του WebView2 | **Όχι** |
| Αναστολή tabs / EcoQoS / pagefile | Ναι | Όχι: μόνο ξεφόρτωμα tabs (`max_alive`, χαμηλή RAM) |
| RAM ανά tab στο task manager | Ναι | Μόνο το σύνολο του browser |
| Tracking prevention | Edge (basic / balanced / strict) | Intelligent Tracking Prevention του WebKit (on / off) |
| Global Privacy Control | Header `Sec-GPC` + JS | Μόνο `navigator.globalPrivacyControl` |
| Λήψεις | Παύση / συνέχεια / ακύρωση | Μόνο ακύρωση |
| Zoom με Ctrl+ροδέλα | Ναι | Μόνο Ctrl +/−/0 |
| Προεπιλεγμένος browser | Ρυθμίσεις Windows | `xdg-settings` (κουμπί στις ρυθμίσεις) |
| Ενημερώσεις | `VeloriaSetup.exe` | `veloria-linux-x86_64` (+ `.sha256`) στο release |

## Τι κάνει

**Tabs**
- Μέχρι `max_alive` ζωντανά tabs. Τα υπόλοιπα κλείνουν και κρατιέται μόνο το URL.
- Tabs στο παρασκήνιο: πρώτα μπαίνουν σε αναστολή (`TrySuspend`) και μετά από Χ λεπτά κλείνουν. Εξαιρούνται τα tabs που παίζουν ήχο.
- *(Firefox)* Ξεφόρτωμα όταν η RAM του συστήματος περάσει ένα όριο (προεπιλογή 80%), ένα tab ανά 2 δευτερόλεπτα.
- *(Firefox)* Έξυπνη σειρά: πρώτα κλείνουν τα πιο παλιά και πιο βαριά tabs. Ποτέ το ενεργό, τα καρφιτσωμένα (δεξί κλικ) και όσα παίζουν ήχο.

**Μνήμη και CPU**
- *(Edge)* Efficiency mode: τα processes των tabs στο παρασκήνιο τρέχουν με EcoQoS και χαμηλότερη προτεραιότητα.
- Tabs σε αναστολή → SSD: `EmptyWorkingSet` στα renderers τους, οπότε οι σελίδες τους πάνε στο pagefile.
- *(Firefox `about:processes`)* Task manager (Shift+Esc): RAM ανά tab, RAM συστήματος, μπλοκαρισμένα αιτήματα, ξεφόρτωμα και καρφίτσωμα.

**Σελίδες**
- *(uBlock Origin)* Adblock με τη μηχανή `adblock-rust` του Brave (EasyList, EasyPrivacy και προαιρετικά cookie notices). Μπλοκάρει στο δίκτυο μέσω `WebResourceRequested` και κρύβει στοιχεία με cosmetic filtering. Οι λίστες ενημερώνονται κάθε 4 μέρες. Η έτοιμη μηχανή αποθηκεύεται στο `engine.dat` και φορτώνει αμέσως.
  - Λίστες uBlock Origin (Filters, Quick fixes, Unbreak, Privacy) και τα scriptlets του (`+js(...)`), ενεργά από προεπιλογή. Αυτά αφαιρούν τις διαφημίσεις μέσα στα βίντεο του YouTube (`json-prune` στα `adPlacements`/`playerAds`), κάτι που το μπλοκάρισμα στο δίκτυο μόνο του δεν κάνει. Τα scriptlets κατεβαίνουν από το `src/js/resources/` του uBlock και μετατρέπονται σε resources του adblock-rust χωρίς Node (`src/ubo.rs`), αποθηκεύονται στο `filters/resources.json`.
  - Σε κάθε πλοήγηση η καρτέλα καταχωρεί για τη σελίδα ένα script που τρέχει πριν από τα scripts της (`AddScriptToExecuteOnDocumentCreated`): πρώτα τα scriptlets, μετά το CSS απόκρυψης του site. Οι γενικοί κανόνες απόκρυψης (`##.ad-box`) εφαρμόζονται μόνο όσα ταιριάζουν στις κλάσεις και τα ids που χρησιμοποιεί η σελίδα, όπως στο uBlock.
  - Έλεγχος: 4 βίντεο με φόρτωση σελίδας και 4 με πλοήγηση μέσα στο YouTube, κανένα με διαφήμιση (πριν: 2 στα 4).
  - Δεν καλύπτονται ακόμα τα ενσωματωμένα βίντεο YouTube μέσα σε άλλα sites (iframes): εκεί ισχύει μόνο το μπλοκάρισμα στο δίκτυο.
  Δεν πιάνει τα αιτήματα των service workers: αν τα έπιανε, χαλούσαν οι εικόνες από άλλα domains (π.χ. τα εικονίδια του Gmail). Το αίτημα της σελίδας ελέγχεται ούτως ή άλλως πριν φτάσει στον service worker.
- *(Firefox)* Reader view (F9) με το Readability.js της Mozilla. Η σελίδα γίνεται σκέτο κείμενο, χωρίς scripts, και η αρχική σελίδα κλείνει.
- Injected script: μικρότερο `srcset`, lazy εικόνες και iframes, αφαίρεση chat widgets, autoplay off, παύση βουβών videos στο παρασκήνιο.

**Μπάρα διευθύνσεων**
- Προτάσεις από το ιστορικό (frecency όπως ο Firefox: πόσο συχνά × πόσο πρόσφατα) και αυτόματη συμπλήρωση μέσα στη μπάρα (`you` → `youtube.com`). ↑/↓ για επιλογή, Shift+Del σβήνει μια πρόταση.
- Το `localhost` και οι τοπικές IP ανοίγουν με http.

**Συνδέσεις**
- Τα cookies και οι κωδικοί μένουν στο profile. Τα «session cookies» (συνδέσεις χωρίς «να με θυμάσαι») γίνονται μόνιμα για 30 μέρες στο κλείσιμο και κάθε 5 λεπτά, όπως το «Συνέχεια από εκεί που σταμάτησα» του Chrome.
- Τα tabs της προηγούμενης φοράς ξανανοίγουν κλειστά (φορτώνουν όταν τα πατήσεις). Ctrl+Shift+T ξανανοίγει ένα tab που έκλεισες.
- Ο password manager του WebView2 είναι ανοιχτός (ρυθμίζεται).

**Επεκτάσεις**
- Chrome Web Store: επικόλληση link στις ρυθμίσεις ή κουμπί επεκτάσεων → «Εγκατάσταση αυτής της επέκτασης» πάνω στη σελίδα της. Ο browser κατεβάζει το CRX, το αποσυμπιέζει στο `extensions\` και το φορτώνει με `AddBrowserExtension`.
- Το κουμπί επεκτάσεων ανοίγει το μενού κάθε επέκτασης (π.χ. το popup του Bitwarden).
- Προεγκατεστημένα: SponsorBlock και Bitwarden. Κοστίζουν ~170 MB RAM μαζί (μετρημένο) και κλείνουν από τις ρυθμίσεις.

**Ρυθμίσεις**
- Ανοίγουν σε δική τους καρτέλα (`veloria://settings`), με μενού στο πλάι.
- 7 θέματα (σκούρο, ανοιχτό, AMOLED, μεσάνυχτα, δάσος, τριαντάφυλλο, άμμος) και επιλογή σκούρου/ανοιχτού χρώματος για τα sites.
- Όλα τα παραπάνω ρυθμίζονται, και υπάρχουν εξαιρέσεις ανά site.
- **YouTube optimizer:** το [Open YouTube Optimizer](https://github.com/digital-bombyx/OYO) (MIT, `ui/vendor/`) τρέχει μόνο στο YouTube χωρίς Tampermonkey. Default: H.264 αντί για VP9/AV1, όριο 1080p, χωρίς animations και blur, πιο αραιοί timers. Οι υπόλοιπες ρυθμίσεις του ανοίγουν από το δεξί κλικ στην καρτέλα → «Ρυθμίσεις YouTube» (το κουμπί του πάνω στη σελίδα είναι κρυμμένο). Το Trusted Types policy του περιορίστηκε σε HTML μόνο.
- **Ποιότητα YouTube στο μέγεθος του player:** το βίντεο δεν παίζει σε περισσότερες γραμμές από όσες δείχνει ο player (π.χ. 480p σε κανονικό παράθυρο, 1080p σε πλήρη οθόνη), μέχρι το όριο του OYO. Ένα βίντεο: 549 MB private αντί για 591.
- **Popup κατά ζήτηση:** οι προτάσεις της γραμμής διεύθυνσης, τα μενού και το πάνελ λήψεων φτιάχνονται όταν χρειαστούν (από το κλικ στη γραμμή διεύθυνσης) και κλείνουν μετά από ένα λεπτό αχρησιμοποίητα, ώστε να μην υπάρχει ένας ακόμα renderer στο παρασκήνιο.
- **Fullscreen:** το fullscreen ενός video γεμίζει όλη την οθόνη (κρύβει τη μπάρα και το περίγραμμα των Windows).
- **Γραμμή διευθύνσεων:** δείχνει πάντα όλη τη διεύθυνση, και στα single-page apps (YouTube, Gmail) μέσω του `SourceChanged` του WebView2.
- **Μενού καρτέλας (δεξί κλικ):** νέα καρτέλα δεξιά, ανανέωση, διπλότυπο, καρφίτσωμα, σίγαση, αποδέσμευση, κλείσιμο, κλείσιμο άλλων, κλείσιμο στα δεξιά, επαναφορά κλειστής. Το εικονίδιο ήχου σε μια καρτέλα κάνει σίγαση.
- **Animations:** καρτέλες που ανοίγουν και κλείνουν ομαλά, γραμμή που γλιστράει κάτω από την ενεργή καρτέλα, spinner και γραμμή φόρτωσης, μενού με fade-in, μετρητής μνήμης που μετράει ομαλά, ομαλή αλλαγή θέματος. Μόνο transform και opacity, και ακολουθούν το «μειωμένη κίνηση» των Windows.
- **Σελιδοδείκτες:** αστέρι στη γραμμή διεύθυνσης (Ctrl+D), μπάρα σελιδοδεικτών κάτω από τη γραμμή εργαλείων (Ctrl+Shift+B, με σύρσιμο για αλλαγή σειράς), σελίδα διαχείρισης `veloria://bookmarks` (Ctrl+Shift+O) με επεξεργασία και εισαγωγή από Chrome, Edge, Brave και Vivaldi. Αποθηκεύονται στο `bookmarks.json`.
- **Λήψεις:** οι λήψεις του WebView2 περνούν από τον Veloria. Κουμπί στη γραμμή εργαλείων με δαχτυλίδι προόδου, πάνελ με τις τελευταίες λήψεις (άνοιγμα, φάκελος, ακύρωση), σελίδα `veloria://downloads` (Ctrl+J) με παύση και συνέχιση. Αποθηκεύονται στο `downloads.json`.
- **Ιστορικό και νέα καρτέλα:** `veloria://history` (Ctrl+H) με αναζήτηση, διαγραφή μιας σελίδας και διαγραφή ανά χρονικό διάστημα. Το Ctrl+T ανοίγει `veloria://newtab` με αναζήτηση, τα πιο συχνά sites και τους σελιδοδείκτες (απενεργοποιείται στις Ρυθμίσεις). Όλες οι σελίδες του browser είναι ένα αρχείο, `ui/pages.html`.
- **Ζουμ ανά site:** Ctrl +/-/0 και Ctrl+τροχός. Το ζουμ κάθε site θυμάται στο `zoom.json` και φαίνεται ως ένδειξη στη γραμμή διεύθυνσης (κλικ για 100%).
- **Ιδιωτική καρτέλα:** Ctrl+Shift+N. Χωρίς ιστορικό και χωρίς θέση στο session, cookies σε δικό της προφίλ που χάνεται στο κλείσιμο. Έχει μωβ γραμμή κάτω από την καρτέλα.
- **Εγκατάσταση:** το ίδιο exe εγκαθίσταται όταν λέγεται `VeloriaSetup.exe` ή τρέχει με `--install`, στο `%LOCALAPPDATA%\Programs\Veloria`, χωρίς δικαιώματα διαχειριστή. Καταχωρείται ως browser (για να γίνει προεπιλεγμένος), φτιάχνει συντομεύσεις, και απεγκαθίσταται από τις Ρυθμίσεις των Windows. Ένα μόνο παράθυρο ανά προφίλ: ένα δεύτερο άνοιγμα στέλνει τα links στο πρώτο.
- **Αυτόματες ενημερώσεις:** η εγκατεστημένη έκδοση ελέγχει τα GitHub Releases του `real69xaros/veloria` μία φορά τη μέρα, κατεβάζει το `VeloriaSetup.exe`, ελέγχει το sha256 και το εφαρμόζει στην επόμενη εκκίνηση. Ρυθμίσεις → Σχετικά για έλεγχο τώρα.
- Η RAM στη μπάρα και στο task manager είναι private bytes (όπως το «memory footprint» του Chrome), όχι working set που μετράει τις κοινές σελίδες πολλές φορές.
- Αρχεία: `%LOCALAPPDATA%\Veloria\` (`settings.toml`, `history.json`, `session.json`, `extensions\`, `filters\`, `webview\`). Αν υπάρχει ο παλιός φάκελος `Featherweight`, μεταφέρεται εκεί στην πρώτη εκκίνηση, και στη θέση του μένει junction, γιατί το WebView2 κρατάει απόλυτα paths για τις επεκτάσεις.
- Λογότυπο: `assets/logo.svg`. Το `build.rs` το κάνει `.ico` (resvg + ico) και το βάζει στο exe με το `winresource`· από εκεί το παίρνουν το παράθυρο και η taskbar. Θέματα Veloria (σκούρο, default) και Veloria ανοιχτό με τα χρώματα του λογότυπου. Τα εικονίδια του UI είναι SVG γραμμές (`ui/icons.js`), χωρίς emoji.

## Συντομεύσεις

- **Tabs:** Ctrl+T νέο, Ctrl+W κλείσιμο, Ctrl+Tab επόμενο, μεσαίο κλικ κλείσιμο, δεξί κλικ μενού.
- **Tabs (συνέχεια):** Ctrl+Shift+Tab προηγούμενο, Ctrl+Shift+T ξανάνοιγμα κλειστού.
- **Πλοήγηση:** Ctrl+L / Ctrl+K γραμμή διεύθυνσης, F5 / Ctrl+R ανανέωση, Alt+←/→ πίσω/μπροστά. Τα πλαϊνά κουμπιά του ποντικιού κάνουν πίσω/μπροστά.
- **Εργαλεία:** F9 reader view, Shift+Esc task manager.
- **Σελιδοδείκτες και σελίδες:** Ctrl+D σελιδοδείκτης, Ctrl+Shift+B μπάρα, Ctrl+Shift+O σελιδοδείκτες, Ctrl+H ιστορικό, Ctrl+J λήψεις.
- **Άλλα:** Ctrl+N νέα καρτέλα, Ctrl+Shift+N ιδιωτική καρτέλα, Ctrl+1..8 καρτέλα, Ctrl+9 τελευταία καρτέλα, Ctrl +/-/0 ζουμ, F6 γραμμή διεύθυνσης, Alt+Home αρχική, F11 πλήρης οθόνη.

Οι συντομεύσεις δουλεύουν και μέσα στη σελίδα (μέσω του `AcceleratorKeyPressed` του WebView2).

## Μέτρηση (2026-12-12, 6 sites: Wikipedia, GitHub, YouTube, Reddit, BBC, Amazon, ~75 δευτερόλεπτα μετά το άνοιγμα)

| Σενάριο | Working set | Private |
|---|---|---|
| Χωρίς optimizations (όλα ζωντανά, χωρίς adblock) | ~1,63 GB | ~930 MB |
| Φάση 1 (3 ζωντανά + αναστολή) | ~1,06 GB | ~560 MB |
| **Φάση 2 default** (+ adblock, efficiency, trim στον SSD) | **~765 MB** | **~625 MB** |

Οι μετρήσεις αλλάζουν αρκετά από τρέξιμο σε τρέξιμο, γιατί τα sites δεν δίνουν πάντα το ίδιο περιεχόμενο. Το trim ρίχνει το working set αλλά όχι τα private bytes, αφού οι σελίδες πάνε στο pagefile και δεν σβήνονται.

## YouTube video (1 tab, 2026-12-12, ~45 δευτερόλεπτα παίξιμο)

| Σενάριο | Working set | Private |
|---|---|---|
| Πριν (VP9, 2160p) | ~1,97 GB | ~1,55 GB |
| Με OYO (H.264, 1080p) | ~1,30 GB | ~850 MB |

Τα περισσότερα είναι ο renderer του YouTube (~330 MB) και το GPU process για την αποκωδικοποίηση (~260 MB). Οι επεκτάσεις (Bitwarden, SponsorBlock) είναι ~100 MB private και κλείνουν από τις ρυθμίσεις.

## Δεν έχει γίνει ακόμα

- Πραγματικό downscale εικόνων (resize + WebP, με cache στον SSD).
- Generic cosmetic filtering (κανόνες με class/id) και scriptlets του uBO.
- Θέση scroll όταν ξαναφορτώνει tab.
- Το WebView2 δεν έχει όλα τα extension APIs του Chrome: μερικές επεκτάσεις μπορεί να μη δουλεύουν πλήρως.

Readability.js: © Mozilla / Arc90, Apache License 2.0 (`ui/vendor/Readability.LICENSE.md`).
