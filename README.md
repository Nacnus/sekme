# Sekme

macOS için Rust ile yazılmış, AltTab benzeri pencere değiştirici. Uygulamalar
arasında değil, tek tek **pencereler** arasında geçiş yapar.

*Sekme is a window switcher for macOS: ⌘ + Tab (or ⌥ / ⌃ + Tab, your choice) cycles
through individual windows, with previews, most recently used first. The interface
is in Turkish.*

## Kurulum

Apple Silicon işlemcili bir Mac ve macOS 13 veya sonrası gerekir. Şimdiye kadar
yalnızca macOS 27'de denendi.

1. [Releases](https://github.com/Nacnus/sekme/releases/latest) sayfasından `.dmg` dosyasını indirip açın, Sekme'yi Applications
   klasörüne sürükleyin.
2. Sekme'yi açın. Uygulama Apple tarafından onaylanmadığı (noter onayı olmadığı)
   için macOS ilk açılışı engeller: "Bitti"ye basın, sonra Sistem Ayarları →
   Gizlilik ve Güvenlik sayfasının altındaki **Yine de Aç** düğmesine tıklayın.
3. Aşağıdaki izinleri verin.

Uygulamanın Dock simgesi yoktur, menü çubuğunda durur. Oturum açılınca kendiliğinden
başlaması için Sistem Ayarları → Genel → Giriş Öğeleri'ne ekleyin.

İzinler (Sistem Ayarları → Gizlilik ve Güvenlik):

- **Erişilebilirlik**: gerekli. Kısayol ve pencereleri öne getirmek için.
- **Ekran Kaydı**: isteğe bağlı. Pencere önizlemeleri için; verilmezse uygulama
  simgesi gösterilir. macOS, izinden sonra uygulamayı yeniden açmanızı isteyebilir.

Parola alanı odaktayken ya da Terminal'de "Güvenli Klavye Girişi" açıkken macOS
tuşları hiçbir uygulamaya iletmez; bu sırada ⌘ + Tab macOS'in kendi uygulama
değiştiricisini açar.

Sekme açıkken ⌘ + Tab, macOS'in uygulama değiştiricisi yerine Sekme'yi açar.
Sekme'den çıkınca veya menüden ⌘'u kapatınca eski davranış geri gelir. AltTab da
aynı kısayola ayarlıysa birini kapatın.

## Kısayollar

| Tuş | İşlev |
| --- | --- |
| ⌘ + Tab | Aç / sonraki pencere |
| ⌘ + ⇧ + Tab | Önceki pencere |
| ⌘ + Tab'ın üstündeki tuş | Yalnızca öndeki uygulamanın pencereleri (ör. iki Chrome penceresi) |
| Oklar | Izgarada gezin |
| ⌘'u bırak, Return, Space veya tıklama | Seçili pencereye geç |
| Esc | Vazgeç |
| W veya kutudaki × | Seçili pencereyi kapat (panel açık kalır) |
| M / H / Q | Pencereyi küçült / uygulamayı gizle / uygulamadan çık |

Pencereler son kullanılma sırasıyla dizilir: en son durduğunuz pencereler yan
yanadır, ⌘ + Tab'a bir kez basmak son iki pencere arasında gidip gelir.

⌘ + Tab'ın üstündeki tuş, macOS'in kendi pencere kısayolunun yerini alır;
istemezseniz menü çubuğundaki Sekme menüsünden kapatın.

### Kısayol tuşunu değiştirme

Menü çubuğundaki Sekme menüsünden ⌘ Command, ⌥ Option ve ⌃ Control arasından
seçin. Birden fazlası aynı anda açık olabilir; örneğin iki klavyede farklı tuşlar
kullanabilirsiniz. Yukarıdaki tabloda ⌘ yerine seçtiğiniz tuş geçer.

- ⌃ + Tab'ı seçerseniz tarayıcılarda ve sekmeli diğer uygulamalarda sekme
  değiştiren ⌃ + Tab çalışmaz.
- ⌥ + Tab'ın üstündeki tuş yazı yazdığı için (Türkçe Q'da `<` veya `|`) paneli açmaz.
- Sistem Ayarları → Klavye → Değiştirici Tuşlar'da tuşların yerini değiştirdiyseniz
  Sekme, klavyenin üstünde yazanı değil macOS'in gördüğü tuşu kullanır.

## Gizlilik

Sekme internete bağlanmaz ve veri toplamaz. Klavye dinleyicisi yalnızca kısayolları
tanımak için kullanılır; pencere görüntüleri bellekte tutulur, normal
kullanımda diske yazılmaz.

## Geliştirme

Rust 1.88 veya sonrası ve Xcode komut satırı araçları gerekir.

```bash
./build-app.sh         # dist/Sekme.app
./build-app.sh --dmg   # ayrıca dağıtılabilir disk görüntüsü
cargo test
cargo run -- --list               # bulunan pencereleri yazar
cargo run -- --render panel.png   # paneli PNG'ye çizer
```

`build-app.sh`, paketi oturum açma anahtar zincirindeki kendinden imzalı "Sekme
Yerel Imza" sertifikasıyla imzalar; izinler bu sertifikaya bağlı olduğu için yeni
derlemelerde de geçerli kalır. Başka bir imza kimliği için
`SIGN_ID="Apple Development: …" ./build-app.sh` kullanın.

Sertifika yoksa (ör. başka bir Mac'te) paket ad-hoc imzalanır ve macOS her yeni
derlemeden sonra izinleri yeniden ister. O zaman eski kayıtları silip izinleri
yeniden verin:

```bash
tccutil reset Accessibility dev.sekme.app
tccutil reset ScreenCapture dev.sekme.app
```

Pencere önizlemesi, Space bilgisi ve tek pencereyi öne getirme için Apple'ın
belgelenmemiş API'leri kullanılır (`src/sys.rs`); uygulama bu yüzden App Store'a
uygun değildir ve bir macOS güncellemesi bu özellikleri bozabilir.

## Katkı

Hata bildirimleri ve değişiklik önerileri memnuniyetle karşılanır. Göndermeden önce
`cargo test` ve `cargo clippy --all-targets` temiz geçmeli.

## Lisans

[MIT](LICENSE). Kullanılan bileşenlerin lisansları:
[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
