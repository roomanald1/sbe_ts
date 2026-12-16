import json,pathlib,tempfile,unittest,zipfile,time
from diagnose_cleanup import plan
from diagnose_dispatch import dispatch,ROUTES,HERE
class Release(unittest.TestCase):
    def test_routes(self):
        for file,_ in ROUTES.values():self.assertTrue((HERE/file).is_file())
        self.assertIsNone(dispatch(['financial']))
    def test_retention(self):
        with tempfile.TemporaryDirectory() as t:
            d=pathlib.Path(t)
            for i,mode in enumerate(['scouts','scouts','scouts','audit','financial']):
                p=d/f'sbe-diagnose-v7-20261216-19000{i}-fixture.zip'
                with zipfile.ZipFile(p,'w') as z:z.writestr('report.json',json.dumps({'mode':mode}))
                import os;os.utime(p,(100+i,100+i))
            rm,keep=plan(d,reports=True,now=1000)
            self.assertEqual([p.name for p,_ in rm],['sbe-diagnose-v7-20261216-190000-fixture.zip'])
            self.assertEqual(len(keep),4)
            self.assertFalse(plan(d,keep=[rm[0][0]],reports=True,now=1000)[0])
    def test_recent_and_unknown(self):
        with tempfile.TemporaryDirectory() as t:
            d=pathlib.Path(t)
            for i in range(3):
                p=d/f'sbe-diagnose-v7-20261216-19000{i}-fixture.zip'
                with zipfile.ZipFile(p,'w') as z:z.writestr('report.json','{"mode":"scouts"}')
            self.assertFalse(plan(d,reports=True)[0])
            self.assertFalse(plan(d)[0])
