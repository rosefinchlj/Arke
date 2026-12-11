---
default: minor
---

DLP-encrypted files are marked with a gold padlock: after the file's name in list rows, and over the bottom-right corner of the icon in the Icons view. A file encrypted by IP-guard SafeDoc and the like keeps its name but holds an encrypted container, which is a round 4 KB multiple long and starts with a fixed header. Files of such a size have their first bytes checked while the folder is listed (local drives only; cloud placeholders and system files are never opened), so a plain file is never marked, and encrypting or decrypting a file changes its mark with the next listing refresh

<!-- zh-TW -->
DLP 加密檔案以金色鎖頭標記：在清單行中跟在檔名後面，在圖示檢視中位於圖示右下角。被 IP-guard SafeDoc 等加密的檔案會保留原名，但內容是加密容器：大小恆為 4 KB 的整數倍，開頭是固定標頭。列目錄時只對這種大小的檔案讀取開頭幾個位元組（僅本機磁碟；雲端預留位置與系統檔案不會被開啟），因此一般檔案不會被誤標；檔案加密或解密後，下一次清單重新整理即會更新標記

<!-- zh-CN -->
DLP 加密文件用金色锁头标记：在列表行中跟在文件名后面，在图标视图中位于图标右下角。被 IP-guard SafeDoc 等加密的文件会保留原名，但内容是加密容器：大小恒为 4 KB 的整数倍，开头是固定文件头。列目录时只对这种大小的文件读取开头几个字节（仅本机磁盘；云占位文件与系统文件不会被打开），因此普通文件不会被误标；文件加密或解密后的下一次列表刷新即会更新标记
