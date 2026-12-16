import unittest
from diagnose_method_context import spans,context
class MethodContext(unittest.TestCase):
    def test_nested_and_strings(self):
        t='fn first() {\n let s = r#"}"#; /* { /* } */ } */\n if true { eprintln!("failed: {}", 1); }\n}\nfn second() {\n eprintln!("other");\n}\n'
        a=spans(t);self.assertEqual([(x['function'],x['end']) for x in a],[('first',4),('second',7)]);self.assertTrue(context(t.splitlines(),a,3)['complete']);self.assertEqual(context(t.splitlines(),a,6)['function'],'second')
    def test_outside(self):
        t='fn first() {}\neprintln!("outside");';self.assertEqual(context(t.splitlines(),spans(t),2)['status'],'UNKNOWN')
    def test_large(self):
        t='async fn long() {\n'+' let x = 1;\n'*150+' eprintln!("failed");\n'+' let y = 2;\n'*100+'}';c=context(t.splitlines(),spans(t),152);self.assertFalse(c['complete']);self.assertIn(152,[r['line'] for r in c['lines']]);self.assertLessEqual(len(c['lines']),90)
    def test_trait_signature(self):
        t='trait A {\n fn a(&self);\n fn b(&self) {\n eprintln!("failed");\n }\n}';self.assertEqual([x['function'] for x in spans(t)],['b'])
    def test_nested_function(self):
        t='fn outer() {\n fn inner() {\n eprintln!("failed");\n }\n}';self.assertEqual(context(t.splitlines(),spans(t),3)['function'],'inner')
