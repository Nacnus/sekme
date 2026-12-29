#!/bin/sh
# dist/Sekme.app paketini oluşturur; --dmg ile indirilebilir disk görüntüsünü de.
set -eu
cd "$(dirname "$0")"
case "${1:-}" in
    "" | --dmg) ;;
    *) echo "Kullanım: ./build-app.sh [--dmg]" >&2; exit 2 ;;
esac

export MACOSX_DEPLOYMENT_TARGET=13.0
# Derleyenin ev klasörünün yolu, hata iletileri için ikiliye yazılmasın.
# Yolda boşluk olabilir; bu yüzden seçenekler 0x1f ile ayrılır.
CARGO_ENCODED_RUSTFLAGS=$(printf -- '--remap-path-prefix\037%s=~' "$HOME")
export CARGO_ENCODED_RUSTFLAGS
cargo build --release --locked

app=dist/Sekme.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/sekme "$app/Contents/MacOS/sekme"
cp packaging/Info.plist "$app/Contents/Info.plist"
cp packaging/Sekme.icns LICENSE THIRD-PARTY-LICENSES.txt "$app/Contents/Resources/"
# İzinlerin yeni derlemelerde de geçerli kalması için hep aynı sertifikayla
# imzalanır. Sertifika yoksa ad-hoc imzalanır; o durumda macOS her yeni
# derlemeden sonra izinleri yeniden ister.
local_id="Sekme Yerel Imza"
if [ -z "${SIGN_ID:-}" ]; then
    if security find-identity -p codesigning | grep -qF "\"$local_id\""; then
        SIGN_ID=$local_id
    else
        SIGN_ID=-
        echo "Uyarı: \"$local_id\" sertifikası yok, ad-hoc imzalanıyor; izinler yeniden istenecek." >&2
    fi
fi
codesign --force --sign "$SIGN_ID" "$app"
codesign --verify --strict "$app"
echo "Hazır: $app"

if [ "${1:-}" = --dmg ]; then
    version=$(plutil -extract CFBundleShortVersionString raw packaging/Info.plist)
    dmg="dist/Sekme-$version-$(lipo -archs "$app/Contents/MacOS/sekme").dmg"
    staging=$(mktemp -d)
    trap 'rm -rf "$staging"' EXIT
    cp -R "$app" "$staging/"
    cp packaging/ILK-ACILIS.txt "$staging/İlk açılış.txt"
    ln -s /Applications "$staging/Applications"
    hdiutil create -quiet -ov -fs HFS+ -format UDZO -volname Sekme -srcfolder "$staging" "$dmg"
    echo "Hazır: $dmg"
    shasum -a 256 "$dmg"
fi
