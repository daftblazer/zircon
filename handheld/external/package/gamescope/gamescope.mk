################################################################################
#
# gamescope
#
################################################################################

GAMESCOPE_VERSION = 3.17.4
GAMESCOPE_SITE = $(call github,ValveSoftware,gamescope,$(GAMESCOPE_VERSION))
GAMESCOPE_LICENSE = BSD-2-Clause
GAMESCOPE_LICENSE_FILES = LICENSE

# Its submodules at the versions the release pins, without OpenVR (500 MB, not used). Folder=address.
GAMESCOPE_PARTS = \
	subprojects/libliftoff=https://gitlab.freedesktop.org/matte-schwartz/libliftoff/-/archive/47b903e6a0c018852ff327ececba2e9ad8c62c37/libliftoff-47b903e6a0c018852ff327ececba2e9ad8c62c37.tar.gz \
	subprojects/vkroots=https://github.com/Joshua-Ashton/vkroots/archive/20733b938267dcac60f6ac105dbb757f9cc8df9c/vkroots-20733b938267dcac60f6ac105dbb757f9cc8df9c.tar.gz \
	subprojects/libdisplay-info=https://gitlab.freedesktop.org/emersion/libdisplay-info/-/archive/c67a3e9bedb05ab61c7443704a1a107e76254595/libdisplay-info-c67a3e9bedb05ab61c7443704a1a107e76254595.tar.gz \
	subprojects/wlroots=https://gitlab.freedesktop.org/wlroots/wlroots/-/archive/d783533489e1f75d6886c2ab5c5960090ef268f8/wlroots-d783533489e1f75d6886c2ab5c5960090ef268f8.tar.gz \
	src/reshade=https://github.com/Joshua-Ashton/reshade/archive/696b14cd6006ae9ca174e6164450619ace043283/reshade-696b14cd6006ae9ca174e6164450619ace043283.tar.gz \
	thirdparty/SPIRV-Headers=https://github.com/KhronosGroup/SPIRV-Headers/archive/d790ced752b5bfc06b6988baadef6eb2d16bdf96/SPIRV-Headers-d790ced752b5bfc06b6988baadef6eb2d16bdf96.tar.gz \
	subprojects/glm=https://github.com/g-truc/glm/archive/0af55ccecd98d4e5a8d1fad7de25ba429d60e863/glm-0af55ccecd98d4e5a8d1fad7de25ba429d60e863.tar.gz \
	subprojects/vulkan-headers=https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/v1.4.335.tar.gz \
	subprojects/stb=https://github.com/nothings/stb/archive/5736b15f7ea0ffb08dd38af21067c314d6a3aae9/stb-5736b15f7ea0ffb08dd38af21067c314d6a3aae9.tar.gz
GAMESCOPE_EXTRA_DOWNLOADS = $(foreach p,$(GAMESCOPE_PARTS),$(lastword $(subst =, ,$(p))))

define GAMESCOPE_EXTRACT_PARTS
	$(foreach p,$(GAMESCOPE_PARTS),\
		mkdir -p $(@D)/$(firstword $(subst =, ,$(p))) && \
		$(TAR) xzf $(GAMESCOPE_DL_DIR)/$(notdir $(p)) --strip-components=1 -C $(@D)/$(firstword $(subst =, ,$(p)))
	)
	cp $(@D)/subprojects/packagefiles/glm/meson.build $(@D)/subprojects/glm/
	cp $(@D)/subprojects/packagefiles/stb/meson.build $(@D)/subprojects/stb/
	rm $(@D)/subprojects/glm.wrap $(@D)/subprojects/stb.wrap
endef
GAMESCOPE_POST_EXTRACT_HOOKS += GAMESCOPE_EXTRACT_PARTS

# The monitor makers' list: pkgconf gives its place on the build machine.
define GAMESCOPE_PNP_IDS_PATH
	$(SED) "s|hwdata_dep.get_variable([^)]*)|'/usr/share/hwdata'|" $(@D)/meson.build
endef
GAMESCOPE_POST_PATCH_HOOKS += GAMESCOPE_PNP_IDS_PATH

GAMESCOPE_DEPENDENCIES = host-pkgconf host-python-glslang host-wayland hwdata libcap libdrm libinput \
	libxcb libxkbcommon luajit-static mesa3d pixman seatd udev vulkan-headers vulkan-loader wayland \
	wayland-protocols xcb-util-wm xlib_libX11 xlib_libXcomposite xlib_libXcursor xlib_libXdamage \
	xlib_libXext xlib_libXfixes xlib_libXi xlib_libXmu xlib_libXrender xlib_libXres xlib_libXtst \
	xlib_libXxf86vm xwayland

# The layer for Vulkan games in X11 windows needs newer Vulkan headers than Buildroot has. Without the layer the frame limit does
# not reach a game that runs without V-Sync.
GAMESCOPE_CFLAGS = $(TARGET_CFLAGS) -I$(@D)/subprojects/vulkan-headers/include
GAMESCOPE_CXXFLAGS = $(TARGET_CXXFLAGS) -I$(@D)/subprojects/vulkan-headers/include
GAMESCOPE_CONF_OPTS = \
	--force-fallback-for=wlroots-0.20,libliftoff,libdisplay-info,vkroots \
	-Ddrm_backend=enabled \
	-Drt_cap=enabled \
	-Dpipewire=disabled \
	-Dsdl2_backend=disabled \
	-Davif_screenshots=disabled \
	-Dinput_emulation=disabled \
	-Dbenchmark=disabled \
	-Denable_openvr_support=false \
	-Denable_tests=false \
	-Denable_zenity=false \
	-Denable_gamescope_wsi_layer=true

$(eval $(meson-package))
