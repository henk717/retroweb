# Live Search, 2007 archive

RetroWeb's Live Search frontend is adapted from two actual Internet Archive
captures (raw `id_` replay, not Wayback toolbar markup):

- [Landing page, September 27, 2007](https://web.archive.org/web/20070927202412id_/http://www.live.com/).
- [Results page, July 11, 2007](https://web.archive.org/web/20070711053012id_/http://search.live.com//results.aspx?q=%7B0%7D&FORM=LSBTOL).
  The captured query returned no results. Its original no-results markup is
  retained in `no-results.html`; successful results use the original CSS
  selectors for result rows, metadata, headings and display URLs. The data
  comes from the same RetroWeb unified search as MSN Search.
- [Homepage CSS, September 26, 2007](https://web.archive.org/web/20070926045108id_/http://www.live.com/live/1.900.9.015/css/searchlanding.css)
- [Results CSS, July 11, 2007](https://web.archive.org/web/20070711085510id_/http://search.live.com/sa/3_6_0_121179/l_sb.css)
- [Original footer script, July 11, 2007](https://web.archive.org/web/20070711085550id_/http://search.live.com/s/hf/hf_en-US.js)
  (footer HTML derived from its output, with fixed year; script is not executed).

All graphics are archived bytes. Asset captures:

| Local filename | Original host/path | Wayback timestamp |
|---|---|---|
| search_go.gif | www.live.com/live/1.900.9.015/img/search_go.gif | 20070926045050 |
| HeaderGradientImage.png | www.live.com/live/1.900.9.015/img/HeaderGradientImage.png | 20070926045059 |
| wl_jewel.gif | www.live.com/live/1.900.9.015/img/wl_jewel.gif | 20070926045118 |
| pp.gif | www.live.com/live/1.900.9.015/img/pp.gif | 20070926045110 |
| brand_prodigy.png | www.live.com/live/1.900.9.015/img/brand_prodigy.png | 20071002175003 |
| wlflag.ico | search.live.com/s/wlflag.ico | 20070711085500 |
| jewel.png | search.live.com/s/jewel.png | 20070710200940 |
| passport.gif | search.live.com/s/passport.gif | 20070710200945 |
| SrchBtn.gif | search.live.com/s/SrchBtn.gif | 20070710201000 |
| HeaderGradientImage.gif | search.live.com/s/HeaderGradientImage.gif | 20070710202126 |
| SbBgL.gif | search.live.com/s/SbBgL.gif | 20070710202203 |
| SbBgR.gif | search.live.com/s/SbBgR.gif | 20070710202146 |
| bullet.gif | search.live.com/s/bullet.gif | 20070710202149 |
| btn_domcol_more.gif | search.live.com/s/live/btn_domcol_more.gif | 20070710202159 |
| btn_domcol_less.gif | search.live.com/s/live/btn_domcol_less.gif | 20070710202137 |
| dom_col_bkgnd.gif | search.live.com/s/live/dom_col_bkgnd.gif | 20070710202206 |
| ico_notify.gif | search.live.com/s/live/ico_notify.gif | 20070710202134 |
| ico_qna_32x32.png | search.live.com/s/live/ico_qna_32x32.png | 20070710202152 |
| refine_bkgrnd.gif | search.live.com/s/live/refine_bkgrnd.gif | 20070710202156 |
| myzoo_ninemsn.gif | search.live.com/s/logo/myzoo_ninemsn.gif | 20070710202141 |
| prodigy_header_bg.png | search.live.com/s/logo/prodigy_header_bg.png | 20070710202129 |

Adaptations: links and all CSS resource URLs are made absolute and routed by
RetroWeb; the form and search terms are dynamic; archived tracking, obsolete
JavaScript menu loaders, RSS discovery and login session tokens are removed.
Other Live services and non-emulated paths still follow the normal proxy route.
No embedded images, CSS or scripts need to be fetched from the internet at
runtime. This does not reproduce the original remote account, advanced search
or non-web search services.
