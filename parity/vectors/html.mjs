// Graba qué hace `lib/html.ts` con HTML bueno, roto y hostil: [html, markdown, ¿parece HTML?].
//
//   node parity/vectors/html.mjs > crates/kravn-gateway/tests/fixtures/text/html.json
import { htmlToMarkdown, looksHtml } from '../../apps/gateway/dist/lib/html.js';

const cases = [
  '', 'texto suelto', ' a  b \n\n\n\n c \t\n d ', '<p>Uno</p><p class="x">Dos<br>tres<br/>cuatro<BR />cinco</p>',
  '<h1>Título</h1><H2 id=a> Dos </H2><h3>3</h3><h4>4</h4><h5>5</h5><h6>6</h6><h7>7</h7>', '<h1>cruzado</h2></h1>', '<header>no es título</header>',
  '<b>uno</b> <strong> dos </strong> <i>tres</i> <em class=x>cuatro</em> <B>cinco</B>', '<body><br><b>x</body>', '<b>a<i>b</b>c</i>', '<img><i>x</i><iframe>y</iframe>',
  '<a href="https://a.com/x?a=1&amp;b=2">enlace <b>fuerte</b></a>', "<a class='y' href='/z' target=_blank>\n z \n</a>", '<a>sin destino</a>', '<a href=https://a.com>sin comillas</a>', '<abbr href="x">a</abbr>',
  '<img src="https://a.com/i.png" alt="foto">', '<img alt="foto" width=3 src="https://a.com/i.png"/>', '<img src=\'data:image/png;base64,AAAA\'>', '<img alt="x" src="&#100;ata:image/png,AA">', '<img alt="x" src=" &amp;#106;avascript:alert(1)">',
  `<img alt="largo" src="https://a.com/${'x'.repeat(2100)}">`, '<img src="">', '<img src="x"><img src="">',
  '<ul><li>uno</li><li> dos <b>y</b> </li></ul><ol><li>tres</ol>', '<ul><li>a<ul><li>b</li></ul></li></ul>', '<link rel=x>', '<pre><code class="js">if (a &lt; b) {\n  c();\n}</code></pre>', 'usar <code>a<b>c</b></code> y <code>&lt;script&gt;</code>',
  '<blockquote>cita <em>larga</em></blockquote>', '<script>alert("<p>")</script>antes<style>p{}</style>después<SCRIPT src=x>\n</Script>', '<script>sin cierre', '<!-- nada <p> -->x<!-- abierto', '<scripts>x</scripts>',
  '<table><tr><th>A</th><th>B|C</th></tr><tr><td>1</td></tr><tr><td> x\n y </td><td><b>z</b></td><td>de más</td></tr></table>',
  '<table class=x><thead><tr><td>&amp;#124;</td><td>&amp;lt;script&amp;gt;</td></tr></thead></table>fin', '<table></table>vacía<table><tr></tr></table>', '<table><tr><td>a<table><tr><td>b</td></tr></table></td></tr></table>',
  'antes<table><tr><td>1</td></tr></table>medio<table><tr><td>2</td></tr></table>', '\0T0\0<table><tr><td>x</td></tr></table>', '<tbody><tr><td>suelta</td></tr></tbody>', '<table><tr><td>a</th></td></tr></table>', '<table><tr><TD>a</TD><Th>b</tH></tr></table>',
  '&amp;&lt;&gt;&quot;&#39;&apos;&nbsp;|&copy;|&#241;|&#xf1;|&#xF1;|&#55296;|&#1114112;|&#99999999;|&#x110000;|&#;', '&amp;amp;lt;b&amp;amp;gt;', '&lt;script&gt;alert(1)&lt;/script&gt; 3 &lt; 4 &lt;!-- &lt;?php', '1 < 2 y 3 > 2', '<<b>>x<</b>>', '<', '<a', '</p', '<p', '<<<<', '<p>a<', 'a</p>b',
  '<div>uno</div><div>dos</div><span>tres</span>', '<p>ñandú 日本 😀 &#128512;</p>', '<bé>x</bé>', '<b\u0301>x</b>', '<p>uno</p>   \n<p>dos</p>\t\n\n\n<p>tres</p>', '<td>x</td>', '<a href="x">a</a><a href="y">b</a>', '<a href="a\nb">x</a>', '<p\nclass="x"\n>y</p\n>',
  '<at id="0">Ana</at>, mirá <attachment id="1"></attachment>', '<x>'.repeat(3),
];
console.log(JSON.stringify(cases.map((c) => [c, htmlToMarkdown(c), looksHtml(c)]), null, 1));
