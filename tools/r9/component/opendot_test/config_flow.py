from homeassistant.config_entries import ConfigFlow


class OpenDotTestFlow(ConfigFlow, domain="opendot_test"):
    async def async_step_user(self, user_input=None):
        return self.async_create_entry(title="OpenDot test speech engines", data={})
