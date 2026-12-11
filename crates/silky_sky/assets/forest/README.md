# 森林的贴图（Scene::Forest，见 src/forest.rs）

地面、树干和林下植物的贴图来自 [Poly Haven](https://polyhaven.com)，CC0（公有领域，不需要署名）。1K 版本，法线缩到 512。枝条的几张是 branches.py 程序画的。
（照片里的林道是土上压着一层碎石、夹着落叶：原来的 `rocky_trail` 已经换掉；碎石先换成 `floor_pebbles_01`，后来又换成颗粒更碎、更灰的 `gravel_floor_02`，
平铺 6.5 m 一张时石子五六厘米大，和照片里近处的碎石差不多；`floor_pebbles_01` 是黄沙里嵌着圆卵石，平着看像一块块干裂的泥。）

| 文件 | 来源 | 用在 |
| --- | --- | --- |
| leaves.jpg / leaves_n.jpg | 纹理 `winter_leaves` 的 diff / nor_gl | 林道和林下铺的落叶（和下面的土按噪声混） |
| floor.jpg / floor_n.jpg | 纹理 `forest_ground_04` | 落叶底下的土 |
| gravel.jpg / gravel_n.jpg | 纹理 `gravel_floor_02` 的 diff（1K）/ nor_gl（缩到 512） | 林道上的碎石（按噪声挑两种尺度，见 forest_geo.wgsl 的 ground_pick） |
| gravel_h.jpg | 纹理 `gravel_floor_02` 的 disp，缩到 512 | 碎石的高度，解码时放进法线那一层的 alpha：石子自己的小影子（forest_geo.wgsl 的 relief_shadow） |
| grass.jpg / grass_n.jpg | 纹理 `forrest_ground_01` 的 diff（1K）/ nor_gl（缩到 512） | 左边山坡、右边土坎上的地面（草、枯草、细枝、针叶夹着土） |
| bark.jpg / bark_n.jpg | 模型 `fir_tree_01` 的 bark_diff / bark_nor_gl | 云杉树干 |
| branch.png / branch_n.png | branches.py 程序画的云杉枝条（俯视，基部在左）：侧枝、小枝都是一圈针叶包着的“瓶刷”，针叶按三维朝向投影；`_n` 是每簇针叶朝哪边（x 沿 u、y 沿 v、z 朝枝条上面） | 树冠里的活枝卡片；法线让一簇簇针叶各自受光（forest_geo.wgsl 的 needle_normal） |
| dead.png | branches.py 程序画的半枯枝条（侧看：主枝在正中，下面垂着一串串细枝，零星几簇针叶） | 树冠以下的长枝，竖着挂（梳子状的垂枝） |
| comb.png / comb_n.png | branches.py 程序画的活枝侧看（主枝在正中，上面一层往上翘的短枝，下面垂着一簇簇长短不齐、再分叉的小枝） | 挂在每根活枝下面的竖卡（贴图从 v = 0.3 起：主枝上面那一层也在卡片上） |
| under.png | plants.py 拿模型 `grass_medium_01`（草丛的 diff、dry_diff、alpha）和 `fern_02`（蕨叶的 diff、alpha）拼的林下植物（侧看，根在每格下边正中，2×2 四格：绿草、蕨、枯草、半黄半绿的草；草丛按原来的宽高比横着压扁塞满一格） | 右边土坎上、左边坡脚和整面坡上的一丛丛植物（三张交叉的竖卡，woods.rs 的 plant，宽按 Woods::new 里林下植物那段的 SIZE 放回原来的宽高比） |

重新生成枝条（要 Pillow 和 numpy，不用下载）：

```
python3 -I branches.py <输出目录>
```

重新生成 under.png：先把这五张下到一个目录里（Poly Haven 模型的 1K 贴图），再

```
python3 -I plants.py <下载目录> <输出目录>
```

- https://dl.polyhaven.org/file/ph-assets/Models/jpg/1k/grass_medium_01/grass_medium_01_diff_1k.jpg
- https://dl.polyhaven.org/file/ph-assets/Models/jpg/1k/grass_medium_01/grass_medium_01_dry_diff_1k.jpg
- https://dl.polyhaven.org/file/ph-assets/Models/png/1k/grass_medium_01/grass_medium_01_alpha_1k.png
- https://dl.polyhaven.org/file/ph-assets/Models/jpg/1k/fern_02/fern_02_diff_1k.jpg
- https://dl.polyhaven.org/file/ph-assets/Models/png/1k/fern_02/fern_02_alpha_1k.png
