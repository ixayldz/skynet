# Skynet

**Windows’ta ekrandaki öğeleri anlayan, sesle veya yazıyla yönetilen açık kaynaklı masaüstü asistanı.**

[![Windows](https://img.shields.io/badge/Windows-10%20%7C%2011%20%C2%B7%20x64-0078D4)](#kurulum)
[![Sürüm](https://img.shields.io/badge/0.1.0-alpha.9-b45309)](https://github.com/ixayldz/skynet/releases/tag/v0.1.0-alpha.9)
[![Lisans](https://img.shields.io/badge/lisans-MIT-16803c)](LICENSE)

[**Windows için indir**](https://github.com/ixayldz/skynet/releases/download/v0.1.0-alpha.9/Skynet-0.1.0-alpha.9-windows-x64.zip) · [Web sitesi](https://ixayldz.github.io/skynet/) · [Hızlı başlangıç](#hızlı-başlangıç) · [Gizlilik](#gizlilik-ve-güvenlik) · [Geliştirici belgeleri](#geliştiriciler-için) · [English](README.en.md)

Skynet’e “Arama kutusuna kedi yaz ve ara” gibi bir görev verin. Skynet, Windows UI Automation üzerinden pencerenin düğmelerini ve metin alanlarını bulur. Seçtiğiniz modele ve çalışma moduna göre adımları gösterebilir, ekranda yol tarif edebilir veya desteklenen işlemleri sizin için yapabilir. Önceki isteğinizi hatırlar: “Aynısını Mehmet için yap” diyebilirsiniz.

<p>
  <img src="docs/images/panel-tr.png" width="820" alt="Skynet paneli dinlerken: karanlık arayüz, canlı küre ve etkinlik listesi">
</p>

> [!IMPORTANT]
> GitHub’daki **alpha.9** paketi Windows masaüstü panelini ve komut satırı araçlarını içerir. Varsayılan `dry-run` modu planlanan işlemleri gösterir. Canlı bir görevi durdurmak için **Esc tuşuna art arda iki kez** basın.

### Masaüstü paneli

Paketi çıkardıktan sonra `skynet-desktop.exe` dosyasını açın veya `.\skynet.exe desktop` komutunu çalıştırın. **Ayarlar** bölümünde dil ve model seçin. İsterseniz basit görevlerde aynı sağlayıcının ekonomik modelini kullanabilirsiniz. Fiyatlar canlı olarak sorgulanmaz.

1. **Görev** sekmesinde isteğinizi yazın. Önce **Deneme** modunu seçin. Bulut modeli kullanıyorsanız bu modda da ekran verisi sağlayıcıya gidebilir.
2. Görevi inceleyip ekran erişimini onaylayın. Üç saniye içinde hedef pencereye geçin.
3. **Rutinler** bölümünde adımları düzenleyin. **Zamanlama** bölümünde tek seferlik veya tekrarlanan görev oluşturun. Zamanı gelen görev inceleme bekler. Uygulama kapalıyken kaçan görevler sonraki açılışta görünür.
4. Görevi sesle de verebilirsiniz. **Sesle söyle** düğmesine basıp birini seçin. Sonra hedef pencereye tıklayıp konuşun.
   - **Tuşla:** **Ctrl + Boşluk** tuşlarını basılı tutup konuşun. Sorulara ve onaylara da aynı tuşla cevap verin.
   - **Tuşsuz sohbet:** Mikrofon oturum boyunca açık kalır. Söze “Skynet” diye başlayın. Skynet cevap verdikten sonra 30 saniye adını söylemeniz gerekmez. Riskli bir adımı sesle yalnızca “Skynet evet” onaylar.

   Ses tanıma DeepSeek veya OpenAI anahtarıyla çalışır. **Ayarlar → Konuşma tanıma** bölümünden seçin. **Kontrol** modu ilk seçimde ne yaptığını açıklar ve buradan açılır.
5. Skynet kaydettiği dosyaların yolunu Etkinlik listesinde gösterir. Dosya diskte istenen yerde değilse veya hiç yazılmadıysa görevi "tamamlandı" saymaz.
6. Pencereyi kapatınca uygulama sistem tepsisinde kalır. Görevi durdurmak, modu değiştirmek veya çıkmak için tepsi simgesine sağ tıklayın.

Excel, Word ve tarayıcı kısayolları için `.\skynet.exe office --help` komutunu kullanın. Canlı konuşmada karşı tarafı sesinizle bölmek ve yankıyı azaltmak için `live --barge-in` seçeneğini kullanın. [Kurulum ve güncelleme belgeleri](docs/RELEASE.md) MSIX dağıtımını açıklar. Taşınabilir ZIP kendini güncellemez.

### alpha.9 ile gelenler

DeepSeek ile gerçek programlarda yapılan denemelerde bulunan hatalar giderildi. [Deneme sonuçları ve sınırları](docs/STATUS.md)

- **Tam ekran pencereler.** Hareketsiz, tam ekran bir pencerenin görüntüsü artık alınabiliyor. DeepSeek V4.1 Flash da ekran görüntüsünü kullanıyor. Bulut modeli kullanıyorsanız bu görüntüler DeepSeek’e gider.
- **Şerit düğmeleri.** Paint gibi programlarda şeritteki düğmelere adıyla basılabiliyor.
- **Dosya ve klasörler.** `D:\Belgeler\rapor.txt` gibi yollar ilk seferde açılıyor. Skynet, Gezgin’den açtığı dosyada çalışmaya devam edebiliyor.
- **Paint’te çizim.** Skynet kalemle düz çizgilerden basit çizimler yapabiliyor. Sonuç her denemede aynı kalitede değil, eğri çizim desteklenmiyor.
- **Türkçe soru.** Skynet takıldığında ne yapacağını seçtiğiniz dilde soruyor.

### alpha.8 ile gelenler

Sesle araya girme ve konuşurken planlama gerçek mikrofonla henüz denenmedi.

- **Windows kurulumu.** [alpha.9 kurucusu](https://github.com/ixayldz/skynet/releases/download/v0.1.0-alpha.9/Skynet-0.1.0-alpha.9-windows-x64-setup.exe) yönetici izni istemeden Skynet’i Başlat menüsüne ekler. Güncellemek veya kaldırmak için önce tepsiden çıkın ve kurucuyu yeniden açın. Kurucu imzasızdır. [Kurulum ve doğrulama](docs/RELEASE.md)
- **İstemciden görev verin.** Ayarlar → **Yapay zekâ istemcini bağla** bölümünde Codex, Claude Code, Cursor, Antigravity, OpenCode veya Kiro’yu seçin. Kaydı inceleyip onaylayın. İstemciyi yeniden başlatın ve orada “Skynet araçlarını listele, ekranı okuma” diye deneyin. İstemci hesabını ve modelini kullanır. Skynet’e abonelik anahtarı aktarılmaz. Ekran verilerine denemede bile erişilebilir. [İzinler ve kaldırma](docs/10-CONFIG.md#client-connections)
- **Konuşurken başla.** Bas-konuş oturumunda isteğe bağlıdır. Ek ses tanıma ve model ücreti doğabilir. “Not defterini aç ve …” derken program siz cümleyi bitirmeden açılabilir. Yalnızca bilinen bir programı açma ve kaydırma böyle başlar, diğer eylemler tuşu bıraktıktan sonra kesinleşen metni bekler.
- **Geçmişi inceleyin.** Bir çalışmayı seçip zaman çizelgesine bakın. Adımları ve sonucu görev metni, parametreler ve pencere kimlikleri olmadan Markdown, HTML veya JSON olarak kopyalayın.
- **Çalışırken yönlendirin.** Kalıp gerekmez: “hayır, mavi olsun” veya “bir de tarihi ekle” deyin. “Vazgeç” görevi bırakır. Tuşsuz sohbette adını da söyleyin. Önceden yapılan değişiklikler geri alınmaz.
- **Açık pencereye geçin.** “Açık olan Not Defteri'nde devam et” deyin. Skynet pencerenin başlığını gösterip sorar, onayınızdan önce içini okumaz.
- **Eğri çizin.** Drive modunda daire, eğri ve kapalı şekiller tek kalem darbesiyle çizilir.
- **Araya iş alın.** “Skynet, bu arada, bu pencereyi özetle” deyin. Başarılı olursa Skynet önceki pencereyi yeniden denetler ve kaldığı yerden devam eder. Üç görev bekleyebilir. İki kez Esc tümünü durdurur. [Sesli komutların sınırları](docs/08-AUDIO.md)
- **Bu ne?** Görev ekranındaki bu düğmeyi seçin. Skynet odaktayken imleci bir düğmeye veya seçeneğe götürüp F8’e basın. Açıklama bilgisayarda hazırlanır. Parola ve metin girişleri, desteklenmeyen denetimler ve gizli mod kapsam dışıdır.

- **Yerel konuşma tanıma.** Ayarlar’da **Whisper · Yalnızca yerel** seçeneği, bilgisayarda zaten çalışan ve güvendiğiniz `http://127.0.0.1:8000/v1` sunucusunu kullanır. Bu seçenek sunucu kurmaz. Bağlantı kurulamazsa kayıt başka sağlayıcıya gönderilmez. Planlayıcı ve sesli yanıt hizmeti ayrıca ayarlanır.
- **Geçmişi paylaşın.** Geçmiş’ten bir çalıştırma açıp **Raporu kopyala (Markdown)** seçeneğini kullanın. Tablo yalnızca adım numarası, mod, komut adı, adım sonucu ve süreleri içerir. Nihai görev başarısı ayrıca kontrol edilmelidir.
- **Uzun görevler.** Skynet büyük ekran geçmişini gerektiğinde yerel olarak kısaltır. Adım sırası ve sonuçlar korunur. Planlayıcı en son ekranı yeniden tam olarak görür.

### Modelsiz çalışma ve sonuç kontrolü

Güncel derlemede **Görev → Modelsiz** seçeneğini açın veya `.\skynet.exe run "aşağı kaydır" --no-model` çalıştırın. Varsayılan deneme modunda uygulamaya girdi gönderilmez. Bu seçenek hızlı komutları ve etkin tarifleri kullanır. Eşleşme yoksa durur. Skynet model, konuşma hizmeti veya MCP bağlantısı açmaz. Hedef uygulamanın kendi ağ erişimi devam edebilir.

Canlı görevlerde **Yeni çıktı dosyasını doğrula** alanına yeni bir dosyanın tam yolunu girin. Aynı özellik komut satırında `--expect-file` ile kullanılabilir. Skynet başlangıçta var olan dosyayı reddeder. Sonuçta yeni, boş olmayan bir dosya arar. İçeriği denetlemez. Bu seçenek tarifleri devre dışı bırakır.

```powershell
.\skynet.exe eval --suite bilingual --validate
.\skynet.exe compare once.json sonra.json
```

İlk komut 14 görev tanımını hiçbir görevi çalıştırmadan kontrol eder. İkincisi elinizdeki aynı kapsamlı iki değerlendirme raporunu karşılaştırır. [Windows rekabet planı](docs/REKABET-PLANI.md) hedefleri ve ölçüm yöntemini açıklar.

## Kurulum

Windows 10 sürüm 2004 (derleme 19041) veya üzeri ya da Windows 11, **x64** gerekir. Taşınabilir sürümü kullanmak için Rust, Python veya Node.js kurmanız gerekmez.

1. [Sürüm sayfasından](https://github.com/ixayldz/skynet/releases/tag/v0.1.0-alpha.9) **Skynet-0.1.0-alpha.9-windows-x64.zip** dosyasını indirin. GitHub’ın otomatik hazırladığı *Source code* arşivleri kaynak kodunu içerir.
2. ZIP’in tamamını bir klasöre çıkartın. Masaüstü panelini açmak için `skynet-desktop.exe` dosyasını çalıştırın.
3. Komut satırını kullanmak isterseniz aynı klasörde PowerShell açın ve aşağıdaki komutları çalıştırın.

```powershell
.\skynet.exe --version
.\skynet.exe --help
.\skynet.exe models
```

<details>
<summary>Dosya doğrulama ve Windows bağımlılıkları</summary>

Ön sürümdeki çalıştırılabilir dosyalar imzasızdır. ZIP’in bulunduğu klasörde aşağıdaki komutu çalıştırın. Çıktıyı sürümle birlikte yayımlanan [SHA-256 dosyasındaki](https://github.com/ixayldz/skynet/releases/download/v0.1.0-alpha.9/Skynet-0.1.0-alpha.9-windows-x64.zip.sha256) değerle karşılaştırın. Değerler farklıysa dosyayı çalıştırmayın.

```powershell
Get-FileHash .\Skynet-0.1.0-alpha.9-windows-x64.zip -Algorithm SHA256
```

Windows `VCRUNTIME140` veya `MSVCP140` eksik uyarısı verirse [Microsoft Visual C++ Redistributable x64](https://aka.ms/vs/17/release/vc_redist.x64.exe) bileşenini kurun. ZIP kurulum gerektirmez. Ayarlar ve çalışma kayıtları Windows kullanıcı profilinde tutulur.

</details>

## Hızlı başlangıç

### 1. API anahtarı olmadan deneyin

ZIP’teki `skynet-fixture.exe` küçük bir deneme uygulamasıdır. Uygulamayı bir kez açın ve arama kutusu göründüğünde PowerShell’e dönün.

```powershell
$hedef = (Get-Process -Name skynet-fixture).MainWindowHandle
.\skynet.exe uia dump --hwnd $hedef
```

Çıktıda `Search` adlı metin alanını ve düğmeyi bulun. Her birinin yanında `e11` gibi bir kimlik görürsünüz. Bu komut pencerenin erişilebilirlik ağacını yerel olarak okur. Model çağrısı yapmaz ve alana metin yazmaz.

### 2. Bir model seçin

Doğal dil görevleri için bir sağlayıcı veya çalışan bir yerel model sunucusu gerekir. Örneğin DeepSeek kullanacaksanız aşağıdaki komutla kendi anahtarınızı ekleyin. Anahtarı yalnızca gizli giriş istemine yazın.

```powershell
.\skynet.exe keys set deepseek
.\skynet.exe models deepseek
```

Aşağıdaki örnek proje kataloğundaki `deepseek-flash` modelini kullanır. Hesabınızda farklı bir model varsa kimliği listeden seçin. OpenAI, Anthropic, Gemini, OpenRouter, GLM, MiniMax, Qwen ve OpenAI uyumlu sunucular için [model kataloğuna](crates/skynet-models/vendors.toml) bakın. Hangi modelin neye uygun olduğunu [model karşılaştırması](docs/MODELS.md) anlatır. Sağlayıcılar kullanım ücreti alabilir.

### 3. Önce planı inceleyin

Deneme penceresini açık bırakıp aynı PowerShell oturumunda çalıştırın.

```powershell
$gorev = "Arama kutusuna kedi yaz ve ara"
$model = "deepseek:deepseek-flash"
.\skynet.exe run $gorev --planner $model --hwnd $hedef --mode dry-run
```

Planı kontrol ettikten sonra görevi gerçekten çalıştırmak isterseniz aşağıdaki komutu kullanın. Başlangıç onayını okuyun. Başarılı bir aramadan sonra deneme penceresinde **Results for kedi** görünür.

```powershell
.\skynet.exe run $gorev --planner $model --hwnd $hedef --mode background
```

## Çalışma modları

| Mod | Ne zaman kullanılır? | Davranış |
| --- | --- | --- |
| `dry-run` | İlk denemede | Varsayılan mod. Modelin planladığı eylemleri çalıştırmadan gösterir. |
| `guide` | İşlemi kendiniz öğrenirken | Ekrandaki hedefleri işaretler ve size yol gösterir. |
| `background` | Başka bir pencerede çalışırken | Desteklenen kontrolleri pencere üzerinden yönetir. Bazı uygulamalar arka plan işlemlerini kabul etmez. |
| `drive` | Doğrudan fare ve klavye gerektiğinde | İmleci hareket ettirebilir ve yazı yazabilir. Varsayılan olarak kapalıdır. |

## Ses, tarifler ve MCP

- **Bas konuş** — `.\skynet.exe listen --lang tr` ile **Ctrl + Boşluk** tuşlarını basılı tutun, konuşun ve bırakın. Bu komut yalnızca çevriyazıyı gösterir. `--run` seçeneği metni göreve dönüştürür. Varsayılan ses tanıma OpenAI anahtarı ister. DeepSeek anahtarıyla kullanmak için `--stt deepseek:asr` ekleyin.
- **Tuşsuz sohbet** — `.\skynet.exe listen --run --hands-free` mikrofonu açık tutar. “Skynet, …” diye konuşun, cevabını dinleyin, devam edin.
- **Sesli yanıtlar** — `.\skynet.exe say "Merhaba"` yüklü Windows seslerini kullanır. Bulut üzerinden seslendirme isteğe bağlıdır.
- **Canlı konuşma** — `.\skynet.exe live` OpenAI Realtime, `--provider gemini` ise Gemini Live kullanır. Canlı oturum boyunca mikrofon açık kalır. Kulaklıkla söz kesmek için `--barge-in` kullanılabilir.
- **Tarifler** — `.\skynet.exe recipes list` kayıtlı görevleri listeler. Uygun bir tarif eşleştiğinde Skynet daha önce başarılı olan adımları yeniden kullanabilir.
- **MCP** — `.\skynet.exe mcp` diğer istemcilere `observe`, `act`, `run_task`, `task_status`, `stop` ve `set_mode` araçlarını sunar. Canlı işlemler için açıkça `--allow-live` gerekir.

## Gizlilik ve güvenlik

**Deneme modu da bulut modeline veri gönderebilir.** Görev metni, pencerenin erişilebilirlik bilgileri ve ayarlarınıza bağlı olarak ekran görüntüleri sağlayıcıya iletilebilir. Bulut üzerinden ses tanımada ses verisi de iletilir. **Tuşsuz sohbette odadaki bütün konuşmalar, başkalarınınki de, ses tanıma hizmetine gider.** Hassas içerik bulunan pencereleri kapatın.

İlk denemeleri yalnızca örnek uygulamayla sınırlamak için `%APPDATA%\Skynet\skynet.toml` dosyasındaki ilgili alanları aşağıdaki gibi ayarlayabilirsiniz. Aynı bölüm zaten varsa mevcut değerleri düzenleyin.

```toml
language = "tr"

[models]
planner = "deepseek:deepseek-flash"

[perception]
private_mode = true
private_app = "skynet-fixture.exe"
image_policy = "never"
```

Bu örnek ekran görüntülerini kapatır. İzin verilen pencerenin metinleri modele ulaşabilir. Başka bir uygulamaya geçmeden önce `private_app` değerini değiştirin.

- API anahtarlarını `keys set` ile Windows Kimlik Bilgileri Yöneticisi’nde saklayın. Yapılandırma dosyasına veya hata raporuna eklemeyin.
- Eylemler güvenlik denetiminden geçer. Riskli adımlar onay gerektirebilir. Acil durdurma kancası kurulamazsa canlı kontrol başlamaz.
- Çalışma geçmişi ve denetim günlükleri `%LOCALAPPDATA%\Skynet` altında tutulur. Paylaşmadan önce içeriklerini inceleyin.

[Ayarlar ve komutlar](docs/10-CONFIG.md) · [Güvenlik kuralları](docs/06-SAFETY.md) · [Jarvis profilinden geçiş](docs/10-CONFIG.md#profile-compatibility)

## Ekran görüntüleri

<p>
  <img src="docs/images/voice-tr.png" width="410" alt="Tuşsuz sohbet seçimi ve mikrofon izni">
  <img src="docs/images/settings-tr.png" width="410" alt="Model ve konuşma tanıma ayarları">
</p>

Görüntüler örnek metinlerle alınmıştır. Yapım aşamasındaki Tauri arayüzünün Türkçe ve İngilizce önizlemesini kaynak kodundan açmak için Node.js 24 kurulu bir bilgisayarda aşağıdaki komutları çalıştırın. Tarayıcı önizlemesi Windows’u yönetmez, mikrofonu açmaz ve ayarları kaydetmez.

```powershell
node apps/skynet-desktop/build.mjs
Start-Process .\apps\skynet-desktop\dist\index.html
```

Yerel Tauri uygulaması, cihaz üzerinde Whisper ile konuşma tanıma ve ONNX karar modeli geliştirme aşamasındadır. [İlerleme ve doğrulama notları](docs/STATUS.md) bu özelliklerin durumunu ayrıntılı olarak açıklar.

## Geliştiriciler için

Rust stable (MSVC), Windows SDK ve Visual Studio Build Tools içindeki **C++ ile masaüstü geliştirme** bileşenleri gerekir. İlk derleme bağımlılıkları indirir.

```powershell
git clone https://github.com/ixayldz/skynet.git
cd skynet
cargo build --locked --release -p skynet-cli -p fixture-app
.\target\release\skynet.exe doctor
```

Değişiklik göndermeden önce çalıştırın.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

[Katkı kılavuzu](AGENTS.md) · [Mimari](docs/02-ARCHITECTURE.md) · [Testler](docs/11-TESTING-EVAL.md) · [Performans](docs/BENCHMARKS.md) · [Sürüm hazırlama](docs/RELEASE.md) · [GitHub Actions şablonları](docs/workflows/)

## Lisans

Skynet [MIT lisansı](LICENSE) ile yayımlanır. Paketle birlikte gelen Silero VAD modelinin [kendi MIT lisansı](crates/skynet-audio/models/LICENSE-silero-vad) korunur.
