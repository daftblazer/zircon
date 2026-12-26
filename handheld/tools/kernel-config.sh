#!/bin/sh
# Makes external/board/rp6/linux.defconfig: arm64's defconfig without modules, plus linux.fragment.
#   tools/kernel-config.sh KERNEL_SOURCE CROSS_PREFIX WORK_DIR
# KERNEL_SOURCE has the patches applied. Fails if an option of the fragment doesn't survive.
set -eu
src=$1 cross=$2 out=$3
here=$(cd "$(dirname "$0")/.." && pwd); board=$here/external/board/rp6
mkdir -p "$out"
mk() { make -s -C "$src" O="$out" ARCH=arm64 CROSS_COMPILE="$cross" "$@"; }
mk defconfig
# Other makers' chips, and everything that would be a module, go.
sed -i -E -e 's/^(CONFIG_[A-Z0-9_]+)=m$/# \1 is not set/' \
	-e '/^CONFIG_ARCH_QCOM=/!s/^(CONFIG_ARCH_(ACTIONS|AIROHA|SUNXI|ALPINE|APPLE|ARTPEC|AXIADO|BCM|BCM2835|BCM_IPROC|BCMBCA|BRCMSTB|BERLIN|BLAIZE|BST|CIX|EXYNOS|SPARX5|LAN969X|K3|LG1K|HISI|KEEMBAY|MEDIATEK|MESON|MICROCHIP|MVEBU|NXP|LAYERSCAPE|MXC|S32|MA35|NPCM|REALTEK|RENESAS|ROCKCHIP|SEATTLE|INTEL_SOCFPGA|SOPHGO|STM32|SYNQUACER|TEGRA|TESLA_FSD|SPRD|THUNDER|THUNDER2|UNIPHIER|VEXPRESS|VISCONTI|XGENE|ZYNQMP))=y$/# \1 is not set/' "$out/.config"
cat "$board/linux.fragment" >> "$out/.config"
mk olddefconfig
bad=0
while IFS= read -r line; do
	case $line in
	CONFIG_*) grep -qxF "$line" "$out/.config" || { echo "lost: $line"; bad=1; } ;;
	"# CONFIG_"*" is not set") o=${line#\# }; o=${o%% *}; ! grep -q "^$o=" "$out/.config" || { echo "still on: $o"; bad=1; } ;;
	esac
done < "$board/linux.fragment"
[ $bad = 0 ]
mk savedefconfig
cp "$out/defconfig" "$board/linux.defconfig"
echo "ok: $(grep -c '=y' "$out/.config") options on, $(wc -l < "$board/linux.defconfig") lines saved"
