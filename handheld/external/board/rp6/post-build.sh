#!/bin/sh
# The RP6's firmware into the system; it isn't ours, so it lies outside the repository (ZIRCON_FW, see the Makefile).
set -e
to=$1/lib/firmware/qcom/sm8550/retroidpocket/rp6
mkdir -p "$to"
for f in adsp.mbn adsp_dtb.mbn adspr.jsn adsps.jsn adspua.jsn battmgr.jsn aw883xx_acf.bin; do
	[ -s "$ZIRCON_FW/$f" ] || { echo "firmware missing: $f (looked in ZIRCON_FW)" >&2; exit 1; }
	cp "$ZIRCON_FW/$f" "$to/"
done
# The graphics chip's from linux-firmware (same paths there); the audio DSP's plan (topology) from ArmadaOS.
for f in qcom/a740_sqe.fw qcom/gmu_gen70200.bin qcom/sm8550/a740_zap.mbn qcom/sm8550/AYN-Odin2-tplg.bin; do
	[ -s "$ZIRCON_FW/$f" ] || { echo "firmware missing: $f (looked in ZIRCON_FW)" >&2; exit 1; }
	install -Dm644 "$ZIRCON_FW/$f" "$1/lib/firmware/$f"
done
# Zircon's interface and its gamepad service, built outside Buildroot. Without them Zircon starts the game directly.
for f in zircon-ui zircon-input; do
	[ -z "$ZIRCON_UI_DIR" ] || install -Dm755 "$ZIRCON_UI_DIR/$f" "$1/usr/bin/$f"
done
# Programs that play through ALSA come out at PipeWire.
mkdir -p "$1/etc/alsa/conf.d"
for f in 50-pipewire 99-pipewire-default; do
	ln -sfn "/usr/share/alsa/alsa.conf.d/$f.conf" "$1/etc/alsa/conf.d/$f.conf"
done
