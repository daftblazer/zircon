include $(sort $(wildcard $(BR2_EXTERNAL_ZIRCON_PATH)/package/*/*.mk))

# The spinning cube, straight on the screen: Buildroot leaves it out.
VULKAN_TOOLS_CONF_OPTS += -DBUILD_CUBE=ON

# Games draw with Vulkan through SDL: Buildroot turns that off.
SDL3_CONF_OPTS += -DSDL_VULKAN=ON
