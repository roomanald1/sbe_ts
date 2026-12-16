import pathlib,tempfile,unittest
import diagnose_v6 as v
class V6(unittest.TestCase):
    def test_pass_not_trigger(self):
        self.assertEqual(v.groups({'results':[{'code':'AT_AUDIT_HEALTH','status':'PASS'}]}),{})
    def test_group(self):
        self.assertEqual(v.groups({'results':[{'code':'SCOUT_READ_AMPLIFICATION','status':'WARN'}]}),{'scouts':{'SCOUT_READ_AMPLIFICATION'}})
    def test_rank_and_lines(self):
        with tempfile.TemporaryDirectory() as d:
            root=pathlib.Path(d);p=root/v.FILES['insights'][0];p.parent.mkdir(parents=True);p.write_text('fn harmless() {}\nfn heavy() {\n let cap = 100_000;\n let x = spawn_blocking();\n decoder.read_to_end();\n}\n#[test]\nfn regression() {\n let cap = 100_000;\n}\n')
            r=v.investigate({'results':[{'code':'INSIGHTS_ANON_MEMORY_PRESSURE','status':'WARN'}]},root,False)
            c=r['groups']['insights']['candidates'];self.assertEqual([x['function'] for x in c],['heavy']);self.assertEqual(c[0]['line'],2);self.assertTrue(r['source_sha256']);self.assertIn('LEXICAL',c[0]['confidence']);self.assertIn('heavy',v.brief(r))
    def test_missing(self):
        with tempfile.TemporaryDirectory() as d:
            r=v.investigate({'results':[{'code':'AT_AUDIT_HEALTH','status':'FAIL'}]},d,False);self.assertFalse(r['groups']['audit']['candidates']);self.assertTrue(r['groups']['audit']['missing_files'])
    def test_unrelated(self):
        self.assertFalse(v.groups({'results':[{'code':'RESOURCE_SAMPLE','status':'WARN','observed':'unrelated: high memory'}]}))
