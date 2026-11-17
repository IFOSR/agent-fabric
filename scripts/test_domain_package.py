import copy
import hashlib
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('builder', ROOT / 'scripts/build-domain-package.py')
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)

class PackageContractTests(unittest.TestCase):
    def setUp(self):
        self.intake = json.loads((ROOT / 'examples/domain-intake/food-cold-chain.json').read_text())

    def test_reproducible_package_and_non_overwrite(self):
        with tempfile.TemporaryDirectory() as a, tempfile.TemporaryDirectory() as b:
            pa = builder.compile_intake(self.intake, Path(a))
            pb = builder.compile_intake(self.intake, Path(b))
            for path in pa.rglob('*'):
                if path.is_file(): self.assertEqual(path.read_bytes(), (pb / path.relative_to(pa)).read_bytes())
            with self.assertRaises(ValueError): builder.compile_intake(self.intake, Path(a))

    def test_missing_provenance_writes_nothing(self):
        del self.intake['knowledge'][0]['sourceRef']
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises(ValueError): builder.compile_intake(self.intake, Path(temp))
            self.assertEqual(list(Path(temp).iterdir()), [])

    def test_rejects_unreviewed_policy_undeclared_metric_and_missing_case(self):
        for mutate in [lambda d:d['rules'][0].update(status='confirmed'), lambda d:d['rules'][0].update(metric='unknown'), lambda d:d['fixtures'].pop()]:
            data=copy.deepcopy(self.intake); mutate(data)
            self.assertTrue(builder.validate(data))

    def test_both_examples_satisfy_contract(self):
        for path in (ROOT/'examples/domain-intake').glob('*.json'):
            self.assertEqual(builder.validate(json.loads(path.read_text())), [], str(path))

    def test_business_obligations_require_known_role_metrics_and_knowledge(self):
        for mutate in [lambda d:d.pop('obligations'), lambda d:d['obligations'][0].update(owner='unknown'), lambda d:d['obligations'][0].update(metrics=['unregistered']), lambda d:d['obligations'][0].update(knowledgeRefs=['unknown'])]:
            data=copy.deepcopy(self.intake); mutate(data)
            self.assertTrue(builder.validate(data))
        with tempfile.TemporaryDirectory() as folder:
            package=builder.compile_intake(self.intake,Path(folder))
            manifest=json.loads((package/'package.yaml').read_text())
            self.assertEqual(json.loads((package/manifest['assets']['delivery']['obligationsFile']).read_text()),self.intake['obligations'])

    def test_report_contract_requires_explicit_frozen_claim_dimensions(self):
        for field in ['entity', 'period', 'scope', 'unit', 'evidence', 'gap']:
            data = copy.deepcopy(self.intake)
            data['delivery']['reportContract'][field] = False
            self.assertTrue(any(field in error for error in builder.validate(data)), field)

        data = copy.deepcopy(self.intake)
        data['delivery']['reportContract']['referenceSyntax'] = 'metric@period'
        self.assertTrue(builder.validate(data))

    def test_claim_contract_and_required_table_references_are_checked(self):
        data = copy.deepcopy(self.intake)
        data['metrics'][0]['claimContract']['scope'] = False
        self.assertTrue(builder.validate(data))
        for tables in [{'unknown': {'检查': ['证据']}}, {'assessment': ['证据']}, {'assessment': {'检查': []}}]:
            data = copy.deepcopy(self.intake)
            data['delivery']['requiredTables'] = tables
            self.assertTrue(builder.validate(data))

        data = copy.deepcopy(self.intake)
        data['delivery']['requiredTables'] = []
        self.assertTrue(builder.validate(data))

    def test_generated_manifest_freezes_provenance_and_prompts_binding_rule(self):
        with tempfile.TemporaryDirectory() as folder:
            package = builder.compile_intake(self.intake, Path(folder))
            manifest = json.loads((package / 'build-manifest.json').read_text())
            self.assertEqual(manifest['specVersion'], builder.SPEC_VERSION)
            self.assertEqual(manifest['packageVersion'], self.intake['version'])
            self.assertEqual(len(manifest['intakeDigest']), 64)
            for name, digest in manifest['files'].items():
                self.assertEqual(hashlib.sha256((Path(folder) / name).read_bytes()).hexdigest(), digest)
            knowledge = (package / 'knowledge/handbook.md').read_text()
            self.assertIn(manifest['intakeDigest'], knowledge)
            self.assertIn('metricContracts', knowledge)
            self.assertIn('requiredTables', knowledge)
            package_def = json.loads((package / 'package.yaml').read_text())
            section = package_def['assets']['delivery']['sections'][0]
            self.assertEqual(section['requiredTables'], self.intake['delivery']['requiredTables']['assessment'])
            self.assertIn('指标、证据与履约评价', section['requiredHeadings'])
            prompt = (Path(folder) / 'scenarios' / self.intake['id'] / 'prompts' / 'main.md').read_text()
            self.assertIn('metric@期间#范围!findingId', prompt)
            self.assertIn('referenceBindings', prompt)

    def test_formula_requires_declared_input_units_and_output_metric(self):
        data = copy.deepcopy(self.intake)
        metric = copy.deepcopy(data['metrics'][0])
        metric.update(id='derived.temperature', description='合成计算结果')
        data['metrics'].append(metric)
        rule = data['rules'][0]
        rule.update(check='formula', expr='T', inputs={'T': {'metric': data['metrics'][0]['id'], 'required': True}},
                    claim=metric['id'], params={'inputUnits': {'T': metric['unit']}})
        self.assertEqual(builder.validate(data), [])
        for mutate in [lambda d: d['rules'][0].pop('params'),
                       lambda d: d['rules'][0]['params']['inputUnits'].update(T='cny'),
                       lambda d: d['rules'][0].update(claim='unknown'),
                       lambda d: d['rules'][0].update(unit='ratio')]:
            invalid = copy.deepcopy(data)
            mutate(invalid)
            with tempfile.TemporaryDirectory() as folder:
                with self.assertRaises(ValueError): builder.compile_intake(invalid, Path(folder))
                self.assertEqual(list(Path(folder).iterdir()), [])

    def test_explicit_period_roles_cycles_and_completion_options(self):
        data = copy.deepcopy(self.intake)
        original = data['metrics'][0]
        metric = copy.deepcopy(original)
        metric.update(id='derived.value', description='期间测试')
        data['metrics'].append(metric)
        data['rules'][0].update(check='formula', expr='T', claim=metric['id'],
            inputs={'T': {'metric': original['id'], 'required': True}},
            params={'inputUnits': {'T': metric['unit']}, 'periodContract': {'version': 2, 'inputs': {'T': 'current'}}})
        data['delivery'].update(autoCompose=True, completionTarget='formal_decision')
        self.assertEqual(builder.validate(data), [])
        for mutate in [lambda d:d['rules'][0]['params']['periodContract'].update(version=1),
                       lambda d:d['rules'][0]['params']['periodContract'].update(inputs={'T': 'guess'}),
                       lambda d:d['rules'][0]['inputs']['T'].update(metric=metric['id']),
                       lambda d:d['delivery'].update(autoCompose='true'),
                       lambda d:d['delivery'].update(completionTarget='whatever')]:
            invalid = copy.deepcopy(data)
            mutate(invalid)
            self.assertTrue(builder.validate(invalid))
        with tempfile.TemporaryDirectory() as folder:
            package = builder.compile_intake(data, Path(folder))
            delivery = json.loads((package / 'package.yaml').read_text())['assets']['delivery']
            self.assertTrue(delivery['autoCompose'])
            self.assertEqual(delivery['completionTarget'], 'formal_decision')

    def test_checked_in_examples_match_intake_and_manifest_file_digests(self):
        for path in (ROOT / 'examples/domain-intake').glob('*.json'):
            intake = json.loads(path.read_text())
            package = ROOT / 'packages' / intake['id']
            self.assertEqual(json.loads((package / 'intake.json').read_text()), intake)
            manifest = json.loads((package / 'build-manifest.json').read_text())
            self.assertEqual(manifest['intakeDigest'], builder._digest(intake))
            self.assertEqual(manifest['packageVersion'], intake['version'])
            for name, digest in manifest['files'].items():
                self.assertEqual(hashlib.sha256((ROOT / name).read_bytes()).hexdigest(), digest, name)

    def test_confirmed_knowledge_and_rules_need_reviewer(self):
        data = copy.deepcopy(self.intake)
        data['knowledge'][0]['status'] = 'confirmed'
        data['knowledge'][0].pop('reviewedBy', None)
        self.assertTrue(builder.validate(data))

    def test_revision_upgrade_refuses_changes_without_version_increment_and_keeps_old_build(self):
        previous = copy.deepcopy(self.intake)
        changed = copy.deepcopy(previous)
        changed['knowledge'][0]['text'] += '新增来源说明。'
        self.assertTrue(builder.validate(changed, previous))
        changed['version'] = '0.3.0'
        self.assertEqual(builder.validate(changed, previous), [])
        with tempfile.TemporaryDirectory() as old_folder, tempfile.TemporaryDirectory() as new_folder:
            old = builder.compile_intake(previous, Path(old_folder))
            before = {str(p.relative_to(old)): p.read_bytes() for p in old.rglob('*') if p.is_file()}
            new = builder.compile_intake(changed, Path(new_folder), previous)
            old_manifest = json.loads((old / 'build-manifest.json').read_text())
            new_manifest = json.loads((new / 'build-manifest.json').read_text())
            self.assertEqual(new_manifest['previousIntakeDigest'], old_manifest['intakeDigest'])
            self.assertNotEqual(new_manifest['intakeDigest'], old_manifest['intakeDigest'])
            self.assertEqual(before, {str(p.relative_to(old)): p.read_bytes() for p in old.rglob('*') if p.is_file()})
        changed['version'] = '0.1.0'
        self.assertTrue(builder.validate(changed, previous))
        data = copy.deepcopy(self.intake)
        data['rules'][0]['status'] = 'confirmed'
        data['rules'][0].pop('reviewedBy', None)
        self.assertTrue(builder.validate(data))

if __name__ == '__main__': unittest.main()
