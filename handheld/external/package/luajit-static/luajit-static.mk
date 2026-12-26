################################################################################
#
# luajit-static
#
################################################################################

LUAJIT_STATIC_VERSION = 707c12bf00dafdfd3899b1a6c36435dbbf6c7022
LUAJIT_STATIC_SITE = $(call github,LuaJIT,LuaJIT,$(LUAJIT_STATIC_VERSION))
LUAJIT_STATIC_LICENSE = MIT
LUAJIT_STATIC_LICENSE_FILES = COPYRIGHT
LUAJIT_STATIC_INSTALL_STAGING = YES
LUAJIT_STATIC_INSTALL_TARGET = NO

# libluajit.a alone: linking the luajit program is left out, so nothing of it lands on the device.
define LUAJIT_STATIC_BUILD_CMDS
	$(TARGET_MAKE_ENV) $(MAKE) PREFIX=/usr BUILDMODE=static \
		STATIC_CC="$(TARGET_CC)" DYNAMIC_CC="$(TARGET_CC) -fPIC" \
		TARGET_LD="$(TARGET_CC)" TARGET_AR="$(TARGET_AR) rcus" TARGET_STRIP=true \
		TARGET_CFLAGS="$(TARGET_CFLAGS)" TARGET_LDFLAGS="$(TARGET_LDFLAGS)" \
		HOST_CC="$(HOSTCC)" HOST_CFLAGS="$(HOST_CFLAGS)" HOST_LDFLAGS="$(HOST_LDFLAGS)" \
		-C $(@D) amalg
endef

define LUAJIT_STATIC_INSTALL_STAGING_CMDS
	$(INSTALL) -D -m 0644 $(@D)/src/libluajit.a $(STAGING_DIR)/usr/lib/libluajit-5.1.a
	mkdir -p $(STAGING_DIR)/usr/include/luajit-2.1 $(STAGING_DIR)/usr/lib/pkgconfig
	cp $(addprefix $(@D)/src/,lua.h lualib.h lauxlib.h luaconf.h lua.hpp luajit.h) $(STAGING_DIR)/usr/include/luajit-2.1
	sed -e 's|^prefix=.*|prefix=/usr|' $(@D)/etc/luajit.pc > $(STAGING_DIR)/usr/lib/pkgconfig/luajit.pc
endef

$(eval $(generic-package))
