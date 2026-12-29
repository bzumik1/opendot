import ast
from itertools import chain
import json
from pathlib import Path
import re
from typing import Any

from awesomeversion import AwesomeVersion, AwesomeVersionStrategy
import pytest
import yaml

from custom_components.opendot_boot import client as boot_client
from custom_components.opendot_ota import reports
from custom_components.opendot_ota.update import FAILURES, OPERATIONS, REFUSALS
from homeassistant.const import __version__ as CORE_VERSION

ROOT = Path(__file__).parents[1]
COMPONENTS = ROOT / "custom_components"
DOMAINS = ["opendot_ota", "opendot_boot"]
CHECK = ROOT / "tools" / "ha-quality-check.sh"
OTA_CHECK = ROOT / "tools" / "ha-ota-check.sh"
QUALITY_DOCUMENT = ROOT / "docs" / "ha-integrations-quality.md"

RULES = [
    "action-setup",
    "appropriate-polling",
    "brands",
    "common-modules",
    "config-flow",
    "config-flow-test-coverage",
    "dependency-transparency",
    "docs-actions",
    "docs-conditions",
    "docs-high-level-description",
    "docs-installation-instructions",
    "docs-removal-instructions",
    "docs-triggers",
    "entity-event-setup",
    "entity-unique-id",
    "has-entity-name",
    "runtime-data",
    "test-before-configure",
    "test-before-setup",
    "unique-config-entry",
    "action-exceptions",
    "config-entry-unloading",
    "docs-configuration-parameters",
    "docs-installation-parameters",
    "entity-unavailable",
    "integration-owner",
    "log-when-unavailable",
    "parallel-updates",
    "reauthentication-flow",
    "test-coverage",
    "devices",
    "diagnostics",
    "discovery",
    "discovery-update-info",
    "docs-data-update",
    "docs-examples",
    "docs-known-limitations",
    "docs-supported-devices",
    "docs-supported-functions",
    "docs-troubleshooting",
    "docs-use-cases",
    "dynamic-devices",
    "entity-category",
    "entity-device-class",
    "entity-disabled-by-default",
    "entity-translations",
    "exception-translations",
    "icon-translations",
    "reconfiguration-flow",
    "repair-issues",
    "stale-devices",
    "async-dependency",
    "inject-websession",
    "strict-typing",
]

INTEGRATION_TYPES = {
    "device",
    "entity",
    "hardware",
    "helper",
    "hub",
    "service",
    "system",
    "virtual",
}
IOT_CLASSES = {
    "assumed_state",
    "calculated",
    "cloud_polling",
    "cloud_push",
    "local_polling",
    "local_push",
}
HACS_KEYS = {
    "content_in_root",
    "country",
    "filename",
    "hacs",
    "hide_default_branch",
    "homeassistant",
    "persistent_directory",
    "render_readme",
    "zip_release",
    "name",
}
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")
PINNED = re.compile(
    r"[A-Za-z0-9][A-Za-z0-9._-]*(\[[A-Za-z0-9,_-]+\])?==[A-Za-z0-9][A-Za-z0-9.!+_-]*"
)
DOCUMENT_STATUS = {"done": "done", "exempt": "exempt", "**open**": "todo"}


def load(path: Path) -> Any:
    return json.loads(path.read_text())


def manifest(domain: str) -> dict[str, Any]:
    return dict(load(COMPONENTS / domain / "manifest.json"))


def translations(domain: str) -> dict[str, Any]:
    return dict(load(COMPONENTS / domain / "translations" / "en.json"))


def modules(domain: str) -> list[Path]:
    return sorted((COMPONENTS / domain).glob("*.py"))


def tree(path: Path) -> ast.Module:
    return ast.parse(path.read_text())


def strings(node: ast.AST) -> set[str]:
    return {
        child.value
        for child in ast.walk(node)
        if isinstance(child, ast.Constant) and isinstance(child.value, str)
    }


def version_in_check() -> str:
    found = re.search(r'image="[^"]+:([0-9.]+)@sha256:[0-9a-f]{64}"', CHECK.read_text())
    assert found is not None
    return found[1]


@pytest.mark.parametrize("domain", DOMAINS)
class TestManifest:
    def test_required_keys_are_present(self, domain: str) -> None:
        data = manifest(domain)
        for key in (
            "domain",
            "name",
            "version",
            "codeowners",
            "documentation",
            "issue_tracker",
            "integration_type",
            "iot_class",
            "requirements",
            "loggers",
        ):
            assert key in data

    def test_domain_is_the_directory_name(self, domain: str) -> None:
        assert manifest(domain)["domain"] == domain

    def test_name_is_a_non_empty_text(self, domain: str) -> None:
        name = manifest(domain)["name"]
        assert isinstance(name, str)
        assert name.strip() == name != ""

    def test_version_is_a_valid_version(self, domain: str) -> None:
        version = AwesomeVersion(manifest(domain)["version"])
        assert version.strategy is not AwesomeVersionStrategy.UNKNOWN
        assert version.strategy is AwesomeVersionStrategy.SEMVER

    def test_codeowners_are_github_users(self, domain: str) -> None:
        owners = manifest(domain)["codeowners"]
        assert isinstance(owners, list)
        assert owners
        assert all(isinstance(owner, str) and owner.startswith("@") for owner in owners)

    @pytest.mark.parametrize("key", ["documentation", "issue_tracker"])
    def test_links_are_https_urls(self, domain: str, key: str) -> None:
        url = manifest(domain)[key]
        assert re.fullmatch(r"https://[^\s/]+/\S+", url)

    def test_integration_type_and_iot_class_are_known(self, domain: str) -> None:
        data = manifest(domain)
        assert data["integration_type"] in INTEGRATION_TYPES
        assert data["iot_class"] in IOT_CLASSES

    def test_requirements_are_a_list_of_pinned_packages(self, domain: str) -> None:
        requirements = manifest(domain)["requirements"]
        assert isinstance(requirements, list)
        assert all(PINNED.fullmatch(requirement) for requirement in requirements)

    def test_loggers_name_the_integration_package(self, domain: str) -> None:
        assert manifest(domain)["loggers"] == [f"custom_components.{domain}"]

    def test_keys_are_sorted_with_domain_and_name_first(self, domain: str) -> None:
        keys = list(manifest(domain))
        assert keys[:2] == ["domain", "name"]
        assert keys[2:] == sorted(keys[2:])

    def test_config_flow_is_enabled(self, domain: str) -> None:
        assert manifest(domain)["config_flow"] is True
        assert (COMPONENTS / domain / "config_flow.py").is_file()


class TestHacs:
    def hacs(self) -> dict[str, Any]:
        return dict(load(ROOT / "hacs.json"))

    def test_only_keys_allowed_by_hacs(self) -> None:
        assert set(self.hacs()) <= HACS_KEYS

    def test_name_is_the_first_integration_directory(self) -> None:
        first = sorted(
            path for path in COMPONENTS.iterdir() if path.is_dir() and path.name != "__pycache__"
        )[0]
        assert self.hacs()["name"] == manifest(first.name)["name"]

    def test_the_first_integration_directory_is_the_boot_integration(self) -> None:
        directories = sorted(
            p.name for p in COMPONENTS.iterdir() if p.is_dir() and p.name != "__pycache__"
        )
        assert directories[0] == "opendot_boot"

    def test_homeassistant_version_matches_the_pinned_image(self) -> None:
        assert self.hacs()["homeassistant"] == version_in_check()

    def test_version_agrees_with_the_test_requirements_and_core(self) -> None:
        pin = re.search(
            r"^pytest-homeassistant==(\S+)$",
            (ROOT / "tests" / "requirements.txt").read_text(),
            re.M,
        )
        assert pin is not None
        assert pin[1] == version_in_check() == self.hacs()["homeassistant"] == CORE_VERSION

    def test_image_digest_is_the_same_in_both_check_scripts(self) -> None:
        digests = {DIGEST.findall(path.read_text())[0] for path in (CHECK, OTA_CHECK)}
        assert len(digests) == 1
        assert all(len(DIGEST.findall(path.read_text())) == 1 for path in (CHECK, OTA_CHECK))


def statuses(domain: str) -> dict[str, Any]:
    document = yaml.safe_load((COMPONENTS / domain / "quality_scale.yaml").read_text())
    assert set(document) == {"rules"}
    return dict(document["rules"])


@pytest.mark.parametrize("domain", DOMAINS)
class TestQualityScale:
    def test_rule_names_are_exactly_those_of_home_assistant(self, domain: str) -> None:
        assert len(RULES) == 54
        assert len(set(RULES)) == 54
        assert sorted(statuses(domain)) == sorted(RULES)

    def test_every_status_is_valid(self, domain: str) -> None:
        for rule, value in statuses(domain).items():
            if isinstance(value, str):
                assert value in {"done", "todo"}, rule
                continue
            assert isinstance(value, dict), rule
            assert set(value) == {"status", "comment"}, rule
            assert value["status"] in {"done", "todo", "exempt"}, rule
            assert isinstance(value["comment"], str), rule
            assert value["comment"].strip(), rule

    def test_exempt_rules_always_have_a_comment(self, domain: str) -> None:
        exempt = [r for r, v in statuses(domain).items() if v == "exempt"]
        assert exempt == []

    def test_status_equals_the_table_of_the_document(self, domain: str) -> None:
        column = DOMAINS.index(domain)
        table: dict[str, str] = {}
        for row in QUALITY_DOCUMENT.read_text().splitlines():
            cells = [cell.strip() for cell in row.strip().strip("|").split("|")]
            if (
                len(cells) == 3
                and re.fullmatch(r"`[a-z-]+`", cells[0])
                and cells[1] in DOCUMENT_STATUS
            ):
                assert cells[0].strip("`") not in table
                table[cells[0].strip("`")] = DOCUMENT_STATUS[cells[1 + column]]
        assert sorted(table) == sorted(RULES)
        actual = {
            rule: value if isinstance(value, str) else value["status"]
            for rule, value in statuses(domain).items()
        }
        assert actual == table


def translation_keys(domain: str) -> tuple[set[str], set[str]]:
    keywords: set[str] = set()
    entities: set[str] = set()
    for path in modules(domain):
        for node in ast.walk(tree(path)):
            if (
                isinstance(node, ast.keyword)
                and node.arg == "translation_key"
                and isinstance(node.value, ast.Constant)
            ):
                keywords.add(node.value.value)
            if isinstance(node, ast.Assign) and any(
                isinstance(t, ast.Name) and t.id == "_attr_translation_key" for t in node.targets
            ):
                assert isinstance(node.value, ast.Constant)
                entities.add(node.value.value)
    return keywords, entities


def dynamic_keys(domain: str) -> set[str]:
    if domain == "opendot_ota":
        return {reports.NOT_SENT, reports.OUTCOME_UNKNOWN, "job_failed"} | REFUSALS | FAILURES
    return {
        boot_client.Unavailable.code,
        boot_client.InvalidAnswer.code,
        boot_client.WrongDevice.code,
    }


def flow_errors(domain: str) -> set[str]:
    found: set[str] = set()
    for node in ast.walk(tree(COMPONENTS / domain / "config_flow.py")):
        values: list[ast.expr] = []
        if isinstance(node, ast.Dict):
            values = node.values
        elif isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Subscript):
            values = [node.value]
        found |= {
            value.value
            for value in values
            if isinstance(value, ast.Constant) and isinstance(value.value, str)
        }
    return found | (dynamic_keys(domain) if domain == "opendot_boot" else set())


@pytest.mark.parametrize("domain", DOMAINS)
class TestTranslations:
    def test_translation_keys_of_exceptions_and_issues_exist(self, domain: str) -> None:
        text = translations(domain)
        keywords, _ = translation_keys(domain)
        known = set(text.get("exceptions", {})) | set(text.get("issues", {}))
        assert keywords | dynamic_keys(domain) <= known
        assert dynamic_keys(domain)

    def test_exception_keys_used_for_raising_have_a_message(self, domain: str) -> None:
        exceptions = translations(domain)["exceptions"]
        keywords, _ = translation_keys(domain)
        raised = (keywords | dynamic_keys(domain)) - set(translations(domain).get("issues", {}))
        for key in raised:
            assert exceptions[key]["message"].strip(), key

    def test_entity_translation_keys_exist_with_a_name(self, domain: str) -> None:
        _, entities = translation_keys(domain)
        named = {
            key: text["name"]
            for platform in translations(domain)["entity"].values()
            for key, text in platform.items()
            if "name" in text
        }
        assert entities
        for key in entities:
            assert named[key], key

    def test_entity_translation_keys_have_icons(self, domain: str) -> None:
        _, entities = translation_keys(domain)
        icons = load(COMPONENTS / domain / "icons.json")["entity"]
        assert entities <= {key for platform in icons.values() for key in platform}

    def test_icon_states_are_states_of_the_sensor(self, domain: str) -> None:
        icons = load(COMPONENTS / domain / "icons.json")["entity"]["sensor"]
        sensors = translations(domain)["entity"]["sensor"]
        for key, icon in icons.items():
            assert set(icon.get("state", {})) <= set(sensors[key]["state"])

    def test_config_flow_errors_and_their_texts_match(self, domain: str) -> None:
        texts = translations(domain)["config"]["error"]
        assert flow_errors(domain) == set(texts)
        assert all(text.strip() for text in texts.values())

    def test_config_flow_steps_exist(self, domain: str) -> None:
        steps = translations(domain)["config"]["step"]
        assert {"user", "reconfigure"} <= set(steps)
        for step in steps.values():
            assert step["title"]
            assert step["description"]

    def test_data_fields_have_descriptions(self, domain: str) -> None:
        for step in translations(domain)["config"]["step"].values():
            assert set(step.get("data", {})) == set(step.get("data_description", {}))


def test_boot_abort_reasons_exist() -> None:
    assert {"already_configured", "already_in_progress"} <= set(
        translations("opendot_boot")["config"]["abort"]
    )


def test_boot_state_translations_cover_every_standing() -> None:
    sensor = translations("opendot_boot")["entity"]["sensor"]["boot"]
    assert set(sensor["state"]) == set(boot_client.STANDINGS)


def test_boot_attribute_translations_cover_every_attribute() -> None:
    sensor = translations("opendot_boot")["entity"]["sensor"]["boot"]
    fields = set(boot_client.Observation.__dataclass_fields__) - {"standing"}
    assert set(sensor["state_attributes"]) == fields


def test_ota_state_translations_cover_every_report_state() -> None:
    sensor = translations("opendot_ota")["entity"]["sensor"]["request"]
    assert set(sensor["state"]) == set(reports.STATES)


def test_ota_issues_are_fixable_and_have_a_confirm_step() -> None:
    issues = translations("opendot_ota")["issues"]
    assert set(issues) == {reports.NOT_SENT, reports.OUTCOME_UNKNOWN, reports.CONTROLLER_SILENT}
    notice = issues.pop(reports.CONTROLLER_SILENT)
    assert notice["title"]
    assert notice["description"]
    for issue in issues.values():
        assert issue["title"]
        confirm = issue["fix_flow"]["step"]["confirm"]
        assert confirm["title"]
        assert confirm["description"]


def test_ota_release_note_messages_cover_every_message_used() -> None:
    messages = set(translations("opendot_ota")["entity"]["update"]["release_notes_messages"])
    used: set[str] = set()
    for node in ast.walk(tree(COMPONENTS / "opendot_ota" / "update.py")):
        if (
            isinstance(node, ast.Call)
            and isinstance(node.func, ast.Attribute)
            and node.func.attr == "_message"
            and node.args
            and isinstance(node.args[0], ast.Constant)
        ):
            used.add(node.args[0].value)
    used |= {
        f"{operation}_{outcome}"
        for operation in (*OPERATIONS, "request")
        for outcome in ("failed", "abandoned")
    }
    assert len(used) > 15
    assert used <= messages


def test_ota_services_agree_across_code_yaml_icons_and_translations() -> None:
    from custom_components.opendot_ota.services import SERVICES

    directory = COMPONENTS / "opendot_ota"
    described = yaml.safe_load((directory / "services.yaml").read_text())
    icons = load(directory / "icons.json")["services"]
    texts = translations("opendot_ota")["services"]
    assert set(SERVICES) == set(described) == set(icons) == set(texts)
    for name, schema in SERVICES.items():
        fields = {str(key) for key in (schema or {})}
        assert set(described[name].get("fields", {})) == fields
        assert set(texts[name].get("fields", {})) == fields
        assert texts[name]["name"]
        assert texts[name]["description"]
        assert icons[name]["service"].startswith("mdi:")
        assert described[name]["target"]["entity"] == {
            "integration": "opendot_ota",
            "domain": "update",
        }
        for field in fields:
            assert texts[name]["fields"][field]["name"]
            assert texts[name]["fields"][field]["description"]


def test_requirements_are_all_pinned() -> None:
    lines = [
        line.strip()
        for line in (ROOT / "tests" / "requirements.txt").read_text().splitlines()
        if line.strip() and not line.startswith("#")
    ]
    assert lines
    for line in lines:
        assert PINNED.fullmatch(line), line


def private_uses(domain: str) -> list[str]:
    found: list[str] = []
    for path in modules(domain):
        for node in ast.walk(tree(path)):
            where = f"{path.name}:{getattr(node, 'lineno', 0)}"
            if isinstance(node, ast.ImportFrom):
                parts = (node.module or "").split(".")
                if any(part.startswith("_") for part in parts if part):
                    found.append(f"{where} imports from {node.module}")
                for alias in node.names:
                    if alias.name.startswith("_") or alias.name == "DATA_COMPONENT":
                        found.append(f"{where} imports {alias.name}")
            elif isinstance(node, ast.Import):
                for alias in node.names:
                    if any(part.startswith("_") for part in alias.name.split(".")):
                        found.append(f"{where} imports {alias.name}")
            elif isinstance(node, ast.Attribute):
                owner = node.value
                if node.attr == "DATA_COMPONENT":
                    found.append(f"{where} uses DATA_COMPONENT")
                if node.attr == "data" and (
                    (isinstance(owner, ast.Name) and owner.id == "hass")
                    or (isinstance(owner, ast.Attribute) and owner.attr == "hass")
                ):
                    found.append(f"{where} uses hass.data")
    return found


@pytest.mark.parametrize("domain", DOMAINS)
def test_product_code_uses_no_private_names_or_hass_data(domain: str) -> None:
    assert modules(domain)
    assert private_uses(domain) == []


def test_every_module_of_both_integrations_is_scanned() -> None:
    names = {path.name for path in chain.from_iterable(modules(domain) for domain in DOMAINS)}
    assert {"update.py", "services.py", "reports.py", "diagnostics.py", "sensor.py"} <= names
