import unittest,tempfile,pathlib
import diagnose_error_packet as p
class Tests(unittest.TestCase):
 def test_signature(self):
  self.assertEqual(p.signature('7:44:26 pm [vite] ws proxy error:'),'[vite] ws proxy error:')
  self.assertEqual(p.signature('<n>.947 error auto-trader audit failed'),'auto-trader audit failed')
 def test_merge(self):
  g={'service':'a','level':'ERROR','signature':'<n>.123 error fail','count':2,'source_candidates':[]}
  h={**g,'signature':'<n>.456 error fail','count':3}
  self.assertEqual(p.merge([g,h])[0]['count'],5)
 def test_ambiguous(self):
  n={'file':'a','crate':'a','test':False};b={'file':'b','crate':'b','test':False};c={'file':'c','crate':'b','test':False}
  self.assertEqual(p.resolve('f',b,{'f':[n,b,c]}),[b]);self.assertEqual(p.resolve('f',{'file':'d','crate':'d'},{'f':[n,b,c]}),[])
 def test_neighbors(self):
  with tempfile.TemporaryDirectory() as d:
   root=pathlib.Path(d);f=root/'src/rust/strategy/src/lib.rs';f.parent.mkdir(parents=True);f.write_text('fn outer() {\n inner();\n}\nfn inner() {\n leaf();\n}\nfn leaf() {}\n#[test]\nfn check_inner() {\n inner();\n}\n')
   defs,refs,files,cov=p.source_index(root,{'strategy'});r=p.neighbors(defs['inner'][0],defs,refs,files)
   self.assertEqual(r['callers'][0]['function'],'outer');self.assertEqual(r['callees'][0]['function'],'leaf');self.assertEqual(r['tests'][0]['function'],'check_inner')
 def test_budget(self):
  d={'limitations':'x','groups_before':0,'groups_after':0,'packets':[]};self.assertLess(len(p.render(d,1000)),1000)
if __name__=='__main__':unittest.main()
