include $(sort $(wildcard $(BR2_EXTERNAL_SHARD_PATH)/package/*/*.mk))

# The spinning cube, straight on the screen: Buildroot leaves it out.
VULKAN_TOOLS_CONF_OPTS += -DBUILD_CUBE=ON
